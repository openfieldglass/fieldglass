import * as vscode from "vscode";
import * as fs from "fs";
import * as path from "path";

import {
  IMPORT_COLOR_TABLE_COMMAND,
  importColorTableFile,
  importedColorTable,
  importedColorTables,
  importedPickerColormaps,
  removeImportedColorTables,
  useColorTableStore,
  type PickerColormap,
} from "./color-tables";
import { counted } from "./counted";
import { combinedInUnitsOfA, CompareViews, isCross, type CrossCompare, type CrossRider } from "./compare-views";
import { PanelCommandRunner } from "./panel-commands";
import { csvWarnBytes, defaultColormap } from "./settings";
import { HandleLeases, HeldHandles } from "./handle-leases";
import { CODICON_FONT_CSS, codiconContent } from "./codicons";
import { BufrPages } from "./bufr-page";
import { codiconStyles, escapeHtml, FOCUS_RING_CSS, nonce, PAGE_SCRIPT_ROOT, pageScriptTags, THEME_CONTROLS_CSS } from "./html";
import { chooseFilesTitle, displayProjectionSummary, filesToChoose, gridCoordinates, gridFamilyName, type GridCoordinates, isUnmodeled, unstructuredGridName } from "./grid-names";
import { gridKey, RememberedGridFiles } from "./grid-files";
import {
  ATTR_FULL_LIMIT,
  cutAtCharacter,
  formatByteSize,
  inventoryHtml,
  NOT_DRAWN_CSS,
  reasonHtml,
  isStringList,
  STRING_LIST_CSS,
  stringListHtml,
  type AttributeStrings,
  visibleTextHtml,
  type Inventory,
  type InventoryRow,
  type InventorySection,
} from "./inventory";
// The value helpers the file page and the editor's list share, tested from here.
export { ATTR_FULL_LIMIT, cutAtCharacter, formatByteSize } from "./inventory";
import { type EditorPageData, refreshedP1Value } from "./webview/editor/shared";
import {
  recordOfView,
  readSelection,
  readViewRecord,
  dimensionKeys,
  sameFingerprint,
  sliceFromSelection,
  VIEW_RECORD_VERSION,
  type ViewSelection,
  type ViewSource,
} from "./webview/render-panel/view-record";
// The P1 box's refresh, which the file page runs, is tested from here.
export { refreshedP1Value } from "./webview/editor/shared";
import { couldNotOpen, errorText, nothingToDraw, notAStore, reportProblem } from "./problems";
import { STORE_SCHEMES } from "./store-schemes";
import { explorerFilesPhrase, formatByName, supportedFormatsHtml } from "./formats";
import { OPEN_SAMPLE_COMMAND, openSample } from "./onboarding";
import {
  loadNative,
  nativeBinaryName,
  type AttributeMeta,
  type AxisValues,
  type CombineOp,
  type ColorRange,
  type CombineOpInfo,
  type DatasetMeta,
  type FieldSummary,
  type FieldglassNative,
  type GridField,
  type GridSupport,
  type GridTarget,
  type Handle,
  type Identification,
  type LeftOutCause,
  type LineRequest as LineAlong,
  type LineResult,
  type MessageInfo,
  type MessageListing,
  type PaletteSubject,
  type VariableInfo,
  type VectorMismatch,
  type RangeRefusal,
  type SliceAxes,
  type SliceGrid,
  type Selection,
  type SliceRequest,
  type RenderedGrid,
  type RenderOptions,
} from "./native";
import type { LeftOutArray, MessageGroup, UnstructuredGridInfo, ViewSpec } from "./api.generated";
import { causeReason, FALLBACK_REASON, fallbackReason, nothingDrawable, typeInFull } from "./reasons";
import { AsyncOffThread, CanceledError, isCanceled, isSuperseded, type OffThread } from "./off-thread";
import { paletteDefaultOf, paletteNoteFor, withPaletteDefault } from "./palette-default";
import {
  buildGraticule,
  loadVectorLayer,
  type OverlayGeometry,
  type VectorLayer,
} from "./overlay";
import {
  cleanTitlePart,
  composeDefaultPngName,
  composeExportName,
  composeTabTitle,
  composeSubBase,
  composeTitleLine,
  composeTruncationNote,
  CSV_FIELD_A_NOTE,
  composeSliceNote,
  derivedLabel,
  heldSliceParts,
  memberLabel,
  gribCrumbBase,
  noLongCsvNote,
  NO_SUPPORT,
  PICK_FROM_LIST,
  NOTHING_DRAWABLE,
  UNPLACED_LONG_CSV_NOTE,
  offersOverlays,
  offersSourceView,
  renderImagePanelHtml,
  levelPhrase,
  sliceVectorFields,
  sanitizeExportName,
  sanitizePngName,
  memoAxisDecimals,
  noteLine,
  typesetMinus,
  unavailableControls,
  type CompareFieldOption,
  type PageGroup,
  type PickedMessage,
  type ExportExtension,
  type PanelField,
  type PanelSource,
  type SliceNotePart,
  type SlicePanelData,
  type SliceSpec,
  type UnavailableGroup,
} from "./render-panel";
import {
  isPanelRequest,
  refusalFor,
  type AxisRequest,
  type AxisResultReply,
  type ContourErrorReply,
  type ContourReadyReply,
  type ContourRequest,
  type FieldRequest,
  type LineRequest,
  type LineResultReply,
  type OverlayErrorReply,
  type OverlayReadyReply,
  type OverlayRequest,
  type PanelReply,
  type PanelSubject,
  type ProbeRequest,
  type ProbeResultReply,
  type RequestedField,
  type VectorRequest,
  type VectorResultReply,
  type ZonalRequest,
  type ZonalResultReply,
} from "./panel-protocol";

/** A render panel's tab while its file cannot be read and it names no field
 *  (#1388), as its heading says `NO_FIELD_HEADING` (#1350). */
const NOTHING_DRAWN_TAB = "nothing drawn";

const FORMAT_LABELS: Record<string, string> = {
  grib1: "GRIB Edition 1",
  grib2: "GRIB Edition 2",
  netcdf: "NetCDF",
  geotiff: "GeoTIFF",
  zarr: "Zarr",
  bufr: "BUFR",
  // Not a token `detectBytes` gives: the page's name for a ZIP archive that
  // held no Zarr store (#2066), badged as a file Fieldglass can't read.
  zip: "ZIP",
  unknown: "Unknown",
};

/** Every message in a file, in file order, as a message list shows each one
 *  (#574, #811).
 *
 *  One `messageListing(i)` call per message, the way the browser package lists
 *  a file, rather than a list call of the addon's own: the two hosts answer
 *  with the same `MessageListing`. That is `message(i)` without the grid's
 *  per-row point counts, which nothing here reads and which a reduced grid
 *  carries one of per row, so an O1280 file's listing stays small. Built on
 *  each call, so a caller that needs it repeatedly should hold the result. */
export function listMessages(handle: Handle): MessageListing[] {
  return Array.from({ length: handle.count() }, (_, i) => handle.messageListing(i));
}

/** A handle's variables, as the panel shows them: the browser package's
 *  listing (#1073) with each `units` typeset for display (ADR-0007), the way a
 *  GRIB message's units arrive. A variable this build cannot read stays in
 *  the list with its `unreadable` set (#1136), so the picker shows it, grayed
 *  out with the reason, rather than hiding it; {@link readable} is the test
 *  for one a render may start on. Each keeps its `index`. */
export function listVariables(native: FieldglassNative, handle: Handle): VariableInfo[] {
  return handle.variables().map((v) => ({
    ...v,
    units: v.units == null ? null : native.typesetUnits(v.units) || null,
  }));
}

/** Whether a render may start on `v`: false for a variable whose codec or
 *  filter this build does not decode, every read of which fails (#1136). */
export function readable(v: VariableInfo): boolean {
  return v.unreadable == null;
}

/** What a handle's reader left out, or none when it can't say. */
function leftOutOf(handle: Handle): LeftOutArray[] {
  try {
    return handle.leftOut();
  } catch (err) {
    console.error("[Fieldglass] listing what was left out failed:", err);
    return [];
  }
}

/** A file the editor draws by variables (a NetCDF or HDF5 file, a
 *  GeoTIFF, #1980, or a Zarr store zipped into one file, #2066), by the format token `detectBytes` gave it: its
 *  container's name, which the caption and the list open with, and what to
 *  call it when it does not open. `undefined` for a GRIB file, which is drawn
 *  by messages, and for anything Fieldglass does not read. */
export function sliceFile(format: string): { container: string; opening: string } | undefined {
  if (format === "netcdf") return { container: "NetCDF", opening: "NetCDF or HDF5 file" };
  if (format === "geotiff") return { container: "GeoTIFF", opening: "GeoTIFF file" };
  if (format === "zarr") return { container: "Zarr", opening: "zipped Zarr store" };
  return undefined;
}

/** {@link sliceFile} for a file already open, from the handle's own answer.
 *  A handle that cannot say (closed meanwhile) is taken for NetCDF, the
 *  editor's first such container. */
function sliceFileOf(handle: Handle): { container: string; opening: string } {
  let format = "netcdf";
  try {
    format = handle.format();
  } catch {
    // Kept as NetCDF: the name only captions the panel.
  }
  return sliceFile(format) ?? sliceFile("netcdf")!;
}

/** {@link listVariables} with the addon this extension loaded. */
function listVariablesOf(handle: Handle): VariableInfo[] {
  const native = loadNative();
  return native ? listVariables(native, handle) : handle.variables();
}

/** The steps `indices` holds each axis of `variable` at, by the axis's name,
 *  the `drawn` axes left out: a request's `selection` (#1075). The panel keeps
 *  one index per axis, as its sliders are; the handle takes them by name, as
 *  {@link dimensionKeys} names them. An entry past the end of `indices` is
 *  left out, for Rust to refuse when its axis has more than one step. */
export function selectionOf(
  variable: { index: number; name: string; dims: ReadonlyArray<{ name: string }> } | undefined,
  drawn: readonly number[],
  indices: readonly number[],
): Selection {
  const selection: Selection = {};
  if (!variable) return selection;
  for (const [i, key] of dimensionKeys(variable).entries()) {
    if (drawn.includes(i)) continue;
    const index = indices.find((_, k) => k === i);
    // Defined, not assigned, so a dimension named `__proto__` is a key too.
    if (index !== undefined) {
      Object.defineProperty(selection, key, { value: { index }, enumerable: true, writable: true, configurable: true });
    }
  }
  return selection;
}

/** A panel's slice as the handle's `SliceRequest` (#1073): the panel names the
 *  variable `variableIndex`, the handle `variable`, and its held positions are
 *  named on `variables`' entry for it (#1075). */
export function sliceOf(spec: SliceSpec, variables: readonly VariableInfo[]): SliceRequest {
  return {
    variable: spec.variableIndex,
    yDim: spec.yDim,
    xDim: spec.xDim,
    selection: selectionOf(
      variables.find((v) => v.index === spec.variableIndex),
      [spec.yDim, spec.xDim],
      spec.sliceIndices,
    ),
  };
}

/** A panel's slice without its held positions: what placing it takes. */
function axesOf(spec: SliceSpec): SliceAxes {
  return { variable: spec.variableIndex, yDim: spec.yDim, xDim: spec.xDim };
}

/** A line through a panel's slice as the handle's `LineRequest` (#172): along
 *  `alongDim` of `variable`, every other axis held at its entry in `indices`,
 *  named on `variables`' entry for it (#1075). A `held` line reads one cell,
 *  as a held combined line's Field B does, so every axis is named, the one
 *  read along included. */
export function lineOf(
  variables: readonly VariableInfo[],
  variable: number,
  alongDim: number,
  indices: readonly number[],
  held = false,
): LineAlong {
  return {
    variable,
    alongDim,
    selection: selectionOf(
      variables.find((v) => v.index === variable),
      held ? [] : [alongDim],
      indices,
    ),
  };
}

/** What a slice panel draws: its slice, or that slice combined with Field B,
 *  a slice of `variableIndexB` on the same axes at `sliceIndicesB` (#239), or
 *  the field of another open map (#1070). */
export function sliceTarget(
  spec: SliceSpec,
  compare: { variableIndexB: number; sliceIndicesB: number[]; op: CombineOp } | CrossCompare | null | undefined,
  variables: readonly VariableInfo[],
): GridTarget {
  if (!compare) return sliceOf(spec, variables);
  if (isCross(compare)) return { a: sliceOf(spec, variables), b: compare.b, op: compare.op, fileB: compare.fileB };
  return {
    a: sliceOf(spec, variables),
    b: sliceOf({ ...spec, variableIndex: compare.variableIndexB, sliceIndices: compare.sliceIndicesB }, variables),
    op: compare.op,
  };
}

/** What a message panel draws: its message, or that message combined with
 *  message B (#239), or with the field of another open map (#1070). */
export function messageTarget(index: number, compare: GribCompare | CrossCompare | null | undefined): GridTarget {
  if (!compare) return index;
  if (isCross(compare)) return { a: index, b: compare.b, op: compare.op, fileB: compare.fileB };
  return { a: index, b: compare.messageIndexB, op: compare.op };
}

/** The Compare rider an answer echoes (#1145): the page's own, or, for a
 *  difference with another map, what its page sent, named afresh (#1070). A
 *  handle is no message. */
function echoOf<C extends object>(compare: C | CrossCompare | undefined): C | CrossCompare["echo"] | null {
  if (!compare) return null;
  return isCross(compare) ? compare.echo : compare;
}

/** The name a render panel calls its file or store by (#1038): the last part
 *  of its path, as the explorer shows it. A store is a directory, and a
 *  trailing separator does not hide its name. */
export function sourceName(uri: vscode.Uri): string {
  return path.posix.basename(uri.path);
}

// ---------------------------------------------------------------------------
// Document
// ---------------------------------------------------------------------------

export class FieldglassDocument implements vscode.CustomDocument {
  static async create(uri: vscode.Uri): Promise<FieldglassDocument> {
    const bytes = await vscode.workspace.fs.readFile(uri);
    return new FieldglassDocument(uri, bytes);
  }

  private _bytes: Uint8Array;

  private constructor(public readonly uri: vscode.Uri, bytes: Uint8Array) {
    this._bytes = bytes;
  }

  get bytes(): Uint8Array {
    return this._bytes;
  }

  setBytes(bytes: Uint8Array): void {
    this._bytes = bytes;
  }

  async revertFromDisk(): Promise<void> {
    this._bytes = await vscode.workspace.fs.readFile(this.uri);
  }

  dispose(): void {}
}

// ---------------------------------------------------------------------------
// Provider
// ---------------------------------------------------------------------------

interface EditP1Message {
  type: "edit-p1";
  messageIndex: number;
  value: number;
}

interface ReadyMessage {
  type: "ready";
}

/** The editor's map page asks for the field it draws in a panel of its own
 *  (#1055): its view as it saved it, and a slice page's variable. */
interface OpenInNewPanelMessage {
  type: "openInNewPanel";
  seed?: unknown;
  variableIndex?: unknown;
}

/** The file page's Choose Grid File… button (#1987). */
interface ChooseGridFileMessage {
  type: "chooseGridFile";
}

/** The Open With… button on the page of a file Fieldglass can't read
 *  (#1069). */
interface OpenWithMessage {
  type: "openWith";
}

/** VS Code's Reopen Editor With…, which lists the editors for the active
 *  editor's file and reopens it in the one picked. */
export const REOPEN_WITH_COMMAND = "workbench.action.reopenWithEditor";

/** A message from the editor page, with the number the page was written
 *  under (#1217). Untrusted, as everything from a webview is. */
type WebviewMessage = (
  | EditP1Message
  | ReadyMessage
  | OpenInNewPanelMessage
  | ChooseGridFileMessage
  | OpenWithMessage
) & { page?: unknown };

/** The most of a page's saved view a panel opened from it is written with,
 *  as JSON text (#1055). A page saves a few kilobytes; anything past this
 *  did not come from it, and the panel opens on its defaults instead. */
export const MAX_SEED_LENGTH = 65_536;

/** A page's saved view, as a new panel's page reads it back (#1055): a plain
 *  object of no more than {@link MAX_SEED_LENGTH} characters of JSON, else
 *  nothing. It comes from a webview, so it is checked here and again by the
 *  page that reads it, which takes each value only where it fits a control. */
export function seedOf(seed: unknown): object | undefined {
  if (typeof seed !== "object" || seed === null || Array.isArray(seed)) return undefined;
  let text: string;
  try {
    text = JSON.stringify(seed);
  } catch {
    return undefined;
  }
  if (text.length > MAX_SEED_LENGTH) return undefined;
  return JSON.parse(text) as object;
}

/** How a PNG export ended. The panel shows "Exporting PNG…" the moment it
 *  hands the image over, and only this side knows what happened next, so the
 *  outcome travels back as an `exportPngDone` message. */
export type PngExportOutcome =
  | { status: "saved"; path: string }
  | { status: "canceled" }
  | { status: "failed"; reason: string };

/** What the slice panel needs besides the handle itself (#659).
 *
 * A NetCDF panel is keyed by a document and a Zarr panel by a store path, and
 * neither fact belongs inside the panel. What it actually needs is: how to
 * re-fetch the handle (a revert or a reopen replaces it while the panel lives),
 * where an export should start, and what to caption the geometry.
 *
 * A panel with no handle is a NetCDF one whose document was read again into
 * bytes that did not open (or whose editor closed after it had nothing to
 * draw). A Zarr store's handle is replaced only by a reopen that found
 * variables to draw, and nothing outdates a Zarr panel's gate (it has no
 * document to revert), so its panel always has a handle and is never told
 * {@link FILE_UNREADABLE}.
 */
interface SlicePanelSubject {
  /** The container's handle now, which a panel's gate compares with the one
   *  it holds to notice a revert or a reopen. A request is served from the
   *  gate's handle (#1338); an export is given that one. */
  handle(): Handle | undefined;
  exportDir: vscode.Uri;
  /** The container's name, which the caption opens with: `"NetCDF"`,
   *  `"GeoTIFF"`, `"Zarr"`. */
  container: string;
  /** What the container is, for a message about it: `"file"`, `"store"`. */
  noun: string;
  /** The file or store's name, which the tab and the line under the heading
   *  carry (#1038). */
  source: string;
  /** The document the panel draws from, which a revert writes the panel
   *  again for (#1217). A Zarr store is not a document. */
  document?: vscode.Uri;
  /** Open variable `variableIndex` of the same file or store in a render
   *  panel of its own, starting from `seed`: the editor's "Open in New
   *  Panel" (#1055). Absent for a panel that is not the editor. */
  openBeside?(variableIndex: number, seed?: object): void;
  /** The file or store, as the page's saved view names it, so a window
   *  reload opens the panel on it again (#1065). */
  origin?: ViewSource;
}

/** What the editor holds of the field its own page draws (#1055). */
interface ViewerField {
  /** The number the page is written with now, which its messages carry. */
  page(): number;
  /** Open the field the page draws in a render panel of its own, starting
   *  from `seed`, the view the page saved. A slice page names its variable
   *  (`variableIndex`); a GRIB page's message is the one the provider drew. */
  openInNewPanel(seed: object | undefined, variableIndex?: unknown): void;
  /** Run Choose Grid File… for the page's file, from a list row whose
   *  positions are in other files (#2389). Absent where no row offers it. */
  chooseGridFile?(): void;
}

export class FieldglassEditorProvider
  implements vscode.CustomEditorProvider<FieldglassDocument>
{
  public static readonly viewType = "fieldglass.viewer";
  public static readonly viewTypeAny = "fieldglass.viewer.any";
  /** `.tif` and `.tiff`, offered under Open With and never the default
   *  (owner decision 2 on #1975): most TIFFs are pictures, not geodata, and
   *  VS Code picks an editor by the file's name alone. A user who wants
   *  Fieldglass for a folder of GeoTIFFs names this view type in
   *  `workbench.editorAssociations`. */
  public static readonly viewTypeTiff = "fieldglass.viewer.tiff";
  /** `.h5`, `.hdf5` and `.he5`, offered under Open With and never the
   *  default (owner decision 3 on #1062), so the H5Web extension, which
   *  claims them, stays their default. */
  public static readonly viewTypeHdf5 = "fieldglass.viewer.hdf5";

  public static register(context: vscode.ExtensionContext): {
    provider: FieldglassEditorProvider;
    disposables: vscode.Disposable[];
  } {
    useColorTableStore(context.globalState);
    const provider = new FieldglassEditorProvider();
    // The grid files chosen for ICON fields (#1987, ADR-0019 D5).
    provider.useGridStore(context.globalStorageUri.fsPath);
    const opts = { supportsMultipleEditorsPerDocument: true };
    return {
      provider,
      disposables: [
        vscode.window.registerCustomEditorProvider(FieldglassEditorProvider.viewType, provider, opts),
        vscode.window.registerCustomEditorProvider(FieldglassEditorProvider.viewTypeAny, provider, opts),
        vscode.window.registerCustomEditorProvider(FieldglassEditorProvider.viewTypeTiff, provider, opts),
        vscode.window.registerCustomEditorProvider(FieldglassEditorProvider.viewTypeHdf5, provider, opts),
        // Render panels come back after a window reload with the view they
        // saved (#1065). The editor needs none: VS Code opens a custom
        // editor again itself, with its page's saved state.
        vscode.window.registerWebviewPanelSerializer(
          FieldglassEditorProvider.renderViewType,
          provider.renderPanelSerializer,
        ),
        provider._onDidChangeCustomDocument,
        // The worker thread that runs the long native calls (#1060).
        { dispose: () => provider.offThread.dispose() },
        // The one command this extension contributes (#659). A Zarr store is a
        // *directory*, and `registerCustomEditorProvider` binds to file patterns
        // — so there is no editor path a folder can arrive by, and the entry
        // point has to be a command.
        vscode.commands.registerCommand(FieldglassEditorProvider.openStoreCommand, (folder?: unknown, selected?: unknown) =>
          // From the Explorer menu the clicked folder is the first argument
          // and the whole selection the second (#2063), and the picker is
          // skipped. Anything else, as from the palette, asks as before.
          folder instanceof vscode.Uri
            ? provider.openZarrStoresFromExplorer(folder, selected)
            : provider.promptOpenZarrStore(),
        ),
        // "Open in Fieldglass" on a file in the Explorer (#1980, #1062):
        // TIFF and HDF5 are offered at `option` priority, so without this
        // they open in Fieldglass only through Open With; and a GRIB or
        // NetCDF file another editor has taken opens here too.
        vscode.commands.registerCommand(FieldglassEditorProvider.openInFieldglassCommand, (clicked?: unknown, selected?: unknown) =>
          provider.openFilesFromExplorer(clicked, selected),
        ),
        // List and delete imported color tables (#1062).
        vscode.commands.registerCommand(FieldglassEditorProvider.manageColorTablesCommand, () =>
          provider.manageColorTables(),
        ),
        // A command for every action a map panel offers (#1062).
        ...provider.panelCommands.register(),
        // The folders in the workspace that are Zarr stores, which the
        // Explorer offers Open Zarr Store on whatever they are named
        // (#1062).
        ...watchZarrStoreFolders(),
        // Import a color palette table (#236). A command for the same reason
        // as the one above: it acts on no document.
        vscode.commands.registerCommand(IMPORT_COLOR_TABLE_COMMAND, () =>
          provider.promptImportColorTable(),
        ),
        // Open a saved view (#1528): a `.fgview.json` file from the Explorer,
        // or one picked, or a PNG Fieldglass exported.
        vscode.commands.registerCommand(FieldglassEditorProvider.openViewCommand, (file?: unknown) =>
          provider.openViewFile(file),
        ),
        // Choose Grid File… for the ICON fields of the active editor, and
        // forget the files chosen before (#1987).
        vscode.commands.registerCommand(FieldglassEditorProvider.chooseGridFileCommand, () =>
          provider.chooseGridFilesForActive(),
        ),
        vscode.commands.registerCommand(FieldglassEditorProvider.forgetGridFilesCommand, () =>
          provider.forgetGridFiles(),
        ),
        // Open Sample File, the Get Started walkthrough's first step (#1069).
        vscode.commands.registerCommand(OPEN_SAMPLE_COMMAND, () =>
          openSample(context.extensionUri, FieldglassEditorProvider.viewType),
        ),
      ],
    };
  }

  /** The command id, in one place so `package.json` and the registration cannot
   *  disagree — `extension.test.ts` asserts they match. */
  public static readonly openStoreCommand = "fieldglass.openZarrStore";

  /** The Explorer's "Open in Fieldglass" on a file Fieldglass reads by its
   *  name (#1980, #1062). Kept here beside the view types it opens with,
   *  and checked against `package.json` by `geotiff.test.ts` and
   *  `commands.test.ts`. */
  public static readonly openInFieldglassCommand = "fieldglass.openInFieldglass";

  /** Manage Color Tables… (#1062). Checked against `package.json` by
   *  `commands.test.ts`. */
  public static readonly manageColorTablesCommand = "fieldglass.manageColorTables";

  /** The open maps, as Compare With… offers them to one another (#1070). */
  public readonly compareViews = new CompareViews(
    (op) => combineOpRegistry().find((o) => o.value === op)?.label ?? op,
  );

  /** A request's Compare rider: a difference with another open map (#1070),
   *  or why it can't be drawn, or the page's own, as `own` reads it.
   *  `render`: the request draws the map, and reads the other map's field
   *  now; any other reads the one the picture was drawn with. */
  private riderOf<C>(
    panel: vscode.WebviewPanel,
    req: unknown,
    own: (req: unknown) => C | undefined,
    render = false,
  ): C | CrossCompare | string | undefined {
    return this.compareViews.rider(panel, req, render) ?? own(req);
  }

  /** The commands that run on the active map panel (#1062). */
  public readonly panelCommands = new PanelCommandRunner(() => this._renderPanelKinds.keys(), this.compareViews);

  /** Open View… (#1528): a saved `.fgview.json`, or a PNG's view. Checked
   *  against `package.json` by `view-file.test.ts`. */
  public static readonly openViewCommand = "fieldglass.openView";

  /** Choose Grid File… and Forget Remembered Grid Files (#1987). Checked
   *  against `package.json` by `icon-grid-files.test.ts`. */
  public static readonly chooseGridFileCommand = "fieldglass.chooseGridFile";
  public static readonly forgetGridFilesCommand = "fieldglass.forgetGridFiles";

  /** Open the file the Explorer menu was used on in Fieldglass, or each
   *  file in the selection when the clicked file is one of several selected
   *  (#1980), as "Open Zarr Store" does for folders (#2063). Each opens with
   *  the view type its name is registered for (`openWithViewType`): a
   *  TIFF with the TIFF one (#1980), an HDF5 file with the HDF5 one, and a
   *  GRIB, NetCDF or zipped Zarr file with the viewer's own (#1062).
   *
   *  Anything in the selection that is not named as one of those, or is a
   *  folder, is skipped, and one message names what was. Called with no
   *  file at all, which the menu never does, it says so rather than doing
   *  nothing.
   */
  public async openFilesFromExplorer(clicked: unknown, selected: unknown): Promise<void> {
    if (!(clicked instanceof vscode.Uri)) {
      await reportProblem("warning", {
        summary: `Fieldglass: Open in Fieldglass needs a file. Right-click ${EXPLORER_FILES_PHRASE} in the Explorer.`,
        details: "The command was run without a file, which only the Explorer menu passes it.",
      });
      return;
    }
    const chosen = Array.isArray(selected) ? selected.filter((u): u is vscode.Uri => u instanceof vscode.Uri) : [];
    const several = chosen.length > 1 && chosen.some((u) => u.toString() === clicked.toString());
    const uris = several ? chosen : [clicked];
    const skipped: string[] = [];
    for (const uri of uris) {
      const name = uri.scheme === "file" ? uri.fsPath : uri.toString();
      const viewType = openWithViewType(uri);
      if (viewType === undefined) {
        skipped.push(`${name} (not named as ${EXPLORER_FILES_PHRASE})`);
        continue;
      }
      if (await isFolder(uri)) {
        skipped.push(`${name} (a folder)`);
        continue;
      }
      await vscode.commands.executeCommand("vscode.openWith", uri, viewType);
    }
    if (skipped.length === 0) return;
    await reportProblem("warning", {
      summary:
        skipped.length === 1
          ? "Fieldglass: skipped 1 item, which is not a file Fieldglass opens. Details has which."
          : `Fieldglass: skipped ${skipped.length} items, which are not files Fieldglass opens. Details has which.`,
      details: skipped.join("\n"),
    });
  }

  /** Ask for a folder, and open it if it is a Zarr store.
   *
   * Detection is by the presence of a root metadata document, **not** by the
   * `.zarr` suffix, which is a convention and not a guarantee. A folder that is
   * not a store is reported as such rather than opening as an empty editor,
   * which is the acceptance criterion behind this whole entry point.
   */
  public async promptOpenZarrStore(): Promise<void> {
    // `loadNative` has already told the user when the module would not load.
    if (!loadNative()) return;
    const picked = await vscode.window.showOpenDialog({
      canSelectFiles: false,
      canSelectFolders: true,
      canSelectMany: false,
      openLabel: "Open Zarr Store",
      title: "Select a Zarr store directory",
    });
    const storeUri = picked?.[0];
    if (!storeUri) return;
    // Awaited, so a throw while opening reaches the command and is reported,
    // rather than being dropped as an unhandled rejection.
    await this.openZarrStore(storeUri);
  }

  /** Open the store the Explorer menu was used on, or each store in the
   *  selection when the clicked folder is one of several selected (#2063).
   *
   *  A folder that is not on this machine or its remote, or that is not a
   *  store when several are selected, is skipped, and one message names what
   *  was. A single clicked folder that is not a store is reported by
   *  {@link openZarrStore}, as for the picker.
   */
  public async openZarrStoresFromExplorer(clicked: vscode.Uri, selected: unknown): Promise<void> {
    const native = loadNative();
    if (!native) return;
    const chosen = Array.isArray(selected) ? selected.filter((u): u is vscode.Uri => u instanceof vscode.Uri) : [];
    const several = chosen.length > 1 && chosen.some((u) => u.toString() === clicked.toString());
    const uris = several ? chosen : [clicked];
    const toOpen: vscode.Uri[] = [];
    const skipped: string[] = [];
    for (const uri of uris) {
      if (!STORE_SCHEMES.includes(uri.scheme)) {
        skipped.push(`${uri.toString()} (not on this machine or the remote the window is connected to)`);
      } else if (several && !native.isStore(uri.fsPath)) {
        skipped.push(`${uri.fsPath} (not a Zarr store)`);
      } else {
        toOpen.push(uri);
      }
    }
    for (const uri of toOpen) await this.openZarrStore(uri);
    if (skipped.length === 0) return;
    const schemes = STORE_SCHEMES.map((x) => `${x}:`).join(" or ");
    await reportProblem("warning", {
      summary:
        skipped.length === 1
          ? `Fieldglass: skipped ${skipped.length} folder, which it can't open as a Zarr store. Details has which.`
          : `Fieldglass: skipped ${skipped.length} folders, which it can't open as Zarr stores. Details has which.`,
      details: `Fieldglass opens a Zarr store only from ${schemes}\n${skipped.join("\n")}`,
    });
  }

  /** Open a store the caller has already chosen.
   *
   * Separate from the picker so a test can drive it without a modal dialog, which
   * `@vscode/test-electron` cannot dismiss.
   *
   * A store that opens gets its panel before this returns. When it will not
   * open, the user is told why, and the promise settles once they have
   * dismissed that (#1040).
   */
  public async openZarrStore(storeUri: vscode.Uri): Promise<void> {
    const native = loadNative();
    if (!native) return;
    const name = sourceName(storeUri);
    if (!native.isStore(storeUri.fsPath)) {
      // A folder of stores is the likely mistake, so name the stores in it.
      const inside = await childStores(storeUri, (p) => native.isStore(p));
      await reportProblem("error", notAStore(storeUri.fsPath, name, inside.stores, inside.partial, MAX_FOLDERS_EXAMINED));
      return;
    }
    let handle: Handle;
    try {
      handle = native.openStore(storeUri.fsPath);
    } catch (err) {
      await reportProblem("error", couldNotOpen("Zarr store", name, storeUri.fsPath, err));
      return;
    }
    let problem: ReturnType<typeof nothingToDraw> | undefined;
    try {
      // Only a variable this build can read counts: one it cannot is listed
      // beside the map, but nothing is drawn from it (#1136).
      const listed = listVariables(native, handle);
      const variables = listed.filter(readable);
      // A store of only coordinates, or of only variables this build can't
      // decode, is its map page, saying so, as a file's editor is (#2293).
      const nothing = variables.length === 0 && opensNothingOnMap(handle, listed);
      if (variables.length > 0 || nothing) {
        // Registered only once it is kept, so a store with nothing to draw,
        // closed below, leaves nothing behind (#1060).
        this.offThread.register(handle, { store: storeUri.fsPath });
        this._zarrHandlesByStore.set(storeUri.toString(), handle);
        // The store's page, with its contents beside the map (#1055). Its
        // first variable is drawn once the list is up, as a file's is
        // (#2293, the owner's judgement of #1055).
        if (nothing) this.openZarrRenderPanel(storeUri, null, { viewer: true, nothing: true });
        else this.openZarrRenderPanel(storeUri, variables[0].index, { viewer: true, opening: variables.length > 1 });
        return;

      }
      // A store that opened but holds nothing drawable. `leftOut` and
      // `undrawable` say why for each of its arrays (#1129), and
      // saying so beats a panel with an empty picker.
      problem = nothingToDraw(storeUri.fsPath, handle.leftOut(), handle.undrawable(), handle.undecodable());
    } finally {
      // Kept only by the map, which a store with nothing to draw is not put
      // in (#1204).
      if (this._zarrHandlesByStore.get(storeUri.toString()) !== handle) handle.close();
    }
    await reportProblem("warning", problem);
  }

  /** Ask for a `.cpt` file, import it, and offer it in every open render panel.
   *
   * The file dialog is the only part a test cannot drive, so the rest is
   * {@link importColorTable}. */
  public async promptImportColorTable(): Promise<void> {
    const picked = await vscode.window.showOpenDialog({
      canSelectFiles: true,
      canSelectFolders: false,
      canSelectMany: false,
      openLabel: "Import Color Table",
      title: "Select a GMT color palette table",
      filters: { "Color palette tables": ["cpt"], "All files": ["*"] },
    });
    const uri = picked?.[0];
    if (uri) await this.importColorTable(uri);
  }

  /** Manage Color Tables… (#1062): list the imported color tables, and
   *  delete the ones picked once the user confirms. Every open render panel
   *  is rebuilt, so its picker no longer offers them. Resolves to how many
   *  were deleted. */
  public async manageColorTables(): Promise<number> {
    const tables = importedColorTables();
    if (tables.length === 0) {
      const importOne = "Import Color Table…";
      const chosen = await vscode.window.showInformationMessage(
        "Fieldglass: no color tables are imported. Import Color Table… adds one from a GMT .cpt file.",
        importOne,
      );
      if (chosen === importOne) await vscode.commands.executeCommand(IMPORT_COLOR_TABLE_COMMAND);
      return 0;
    }
    const picked = await vscode.window.showQuickPick(
      tables.map((t) => ({ label: t.label, description: counted(t.stops.length, "color"), name: t.name })),
      {
        canPickMany: true,
        title: "Imported Color Tables",
        placeHolder: "Pick the color tables to delete. A map drawn in one is drawn in another colormap.",
      },
    );
    if (!picked || picked.length === 0) return 0;
    const confirm = "Delete";
    const answer = await vscode.window.showWarningMessage(
      picked.length === 1
        ? `Delete the imported color table "${picked[0].label}"?`
        : `Delete ${picked.length} imported color tables?`,
      { modal: true, detail: picked.map((p) => p.label).join("\n") },
      confirm,
    );
    if (answer !== confirm) return 0;
    const deleted = await removeImportedColorTables(picked.map((p) => p.name));
    for (const rebuild of this._renderPanelBuilders.values()) rebuild();
    void vscode.window.showInformationMessage(
      deleted === 1 ? "Fieldglass: deleted 1 color table." : `Fieldglass: deleted ${deleted} color tables.`,
    );
    return deleted;
  }

  /** Import the color table at `uri`, then rebuild every open render panel so
   *  its picker offers it. Resolves to whether the file was imported. */
  public async importColorTable(uri: vscode.Uri): Promise<boolean> {
    const entry = await importColorTableFile(uri);
    if (!entry) return false;
    for (const rebuild of this._renderPanelBuilders.values()) rebuild();
    return true;
  }

  /** How to rebuild each open render panel's HTML, so an import reaches a panel
   *  that is already open.
   *
   * A rebuild rather than a message to the webview. The panels are created
   * with `retainContextWhenHidden: false`, so a hidden one is reloaded from its
   * HTML when it is shown again, and a message would only reach the visible
   * ones; the HTML is what every one of them reloads from. The script restores
   * its selections from `vscode.setState` on load, so a rebuild repaints what
   * was on screen. */
  private readonly _renderPanelBuilders = new Map<vscode.WebviewPanel, () => void>();
  /** The CSV export a page last asked for, which a message handler starts and
   *  does not wait on; a test waits on it to read the outcome (#1039). */
  private _csvExport: Promise<void> = Promise.resolve();

  /** Build `panel`'s HTML now, and again whenever the colormaps change. */
  private trackRenderPanel(
    panel: vscode.WebviewPanel,
    build: () => void,
    gate: PanelHandleGate<Handle>,
    kind: "grib" | "slice",
    document?: vscode.Uri,
  ): void {
    build();
    this._renderPanelKinds.set(panel, kind);
    // Its page answers the commands run on it (#1062).
    this.panelCommands.listen(panel);
    this._renderPanelBuilders.set(panel, build);
    this._renderPanelGates.set(panel, gate);
    if (document) this._renderPanelDocs.set(panel, document.toString());
    panel.onDidDispose(() => {
      this._renderPanelBuilders.delete(panel);
      this._renderPanelGates.delete(panel);
      this._renderPanelDocs.delete(panel);
      this._renderPanelKinds.delete(panel);
    });
  }
  /** Which kind of file each render panel draws from, for the handle map a
   *  reopen looks in (#1448). */
  private readonly _renderPanelKinds = new Map<vscode.WebviewPanel, "grib" | "slice">();
  /** Each render panel's gate, which a revert tells that its handle is the
   *  old file's (#1338). */
  private readonly _renderPanelGates = new Map<vscode.WebviewPanel, PanelHandleGate<Handle>>();
  /** The document each render panel draws from, for the panels a revert
   *  writes again (#1217). A Zarr panel has none. */
  private readonly _renderPanelDocs = new Map<vscode.WebviewPanel, string>();

  private readonly _onDidChangeCustomDocument =
    new vscode.EventEmitter<vscode.CustomDocumentEditEvent<FieldglassDocument>>();
  public readonly onDidChangeCustomDocument = this._onDidChangeCustomDocument.event;

  /** Who holds each native handle: the maps below, each render panel's gate,
   *  and a CSV export waiting on its dialogs. The last to let go closes it
   *  (#1204), so its native memory is freed then rather than whenever V8
   *  collects the JS object. */
  private readonly leases = new HandleLeases<Handle>((closed) => this.offThread.forget(closed));

  /** Where the long native calls run: napi AsyncTasks on a libuv pool
   *  thread, on the handle itself (#1060, #1527), so a render that takes
   *  seconds holds up no extension. Public for tests. */
  public readonly offThread: OffThread<Handle> = new AsyncOffThread<Handle>();

  // All panels currently rendering each document, keyed by uri.toString().
  private readonly _panelsByDoc = new Map<string, Set<vscode.WebviewPanel>>();

  // GRIB handles per document. Parsed once; subsequent decode / render calls
  // reuse the same handle rather than re-parsing the buffer on every napi call
  // (was #41 — closed by the handle API).
  private readonly _handlesByDoc = new HeldHandles<Handle>(this.leases);

  // NetCDF handles per document, parallel to `_handlesByDoc`: the same `Handle`
  // type (#1073), kept apart because a NetCDF document is opened through the
  // metadata view and its slice panels rather than the message list. Built
  // lazily when a NetCDF file is opened and dropped with the last panel (see
  // `trackPanel`). A GeoTIFF's handle is kept here too (#1980): it is drawn
  // by variables, through the same slice panels.
  private readonly _netcdfHandlesByDoc = new HeldHandles<Handle>(this.leases);
  // Why a ZIP archive's bytes held no Zarr store this build could open
  // (#2066), by document: shown on the editor's page rather than as a
  // notification, since any ZIP (a .docx, a .jar) is detected as one.
  private readonly _zipRefusals = new Map<string, string>();
  /** Zarr store handles, keyed by the store directory's URI (#659).
   *
   * Not by document, because a store has none: a custom editor cannot bind to a
   * directory, so a store arrives from the "Open Zarr Store…" command. Dropped
   * with the store's last panel. */
  private readonly _zarrHandlesByStore = new HeldHandles<Handle>(this.leases);
  /** The render panels open on each store, by the same key. */
  private readonly _panelsByStore = new Map<string, Set<vscode.WebviewPanel>>();
  /** The document of each file open in an editor, by its URI string: a
   *  render panel opened again after a window reload draws from it rather
   *  than reading a second copy of the file (#1065). */
  private readonly _editorDocs = new Map<string, FieldglassDocument>();

  // -------------------------------------------------------------------------
  // CustomEditorProvider lifecycle
  // -------------------------------------------------------------------------

  async openCustomDocument(
    uri: vscode.Uri,
    _openContext?: vscode.CustomDocumentOpenContext,
    _token?: vscode.CancellationToken
  ): Promise<FieldglassDocument> {
    return FieldglassDocument.create(uri);
  }

  async resolveCustomEditor(
    document: FieldglassDocument,
    panel: vscode.WebviewPanel
  ): Promise<void> {
    this.trackPanel(document, panel);
    // Scripts must be enabled so the webview can request and paint a 2-D
    // render of a message's decoded grid. The CSP set in renderHtml is the
    // security boundary — see the comment there for the policy itself.
    // `localResourceRoots` holds only the folder of the pages' bundled
    // scripts (#1809): the CSP (`default-src 'none'`) blocks every other load,
    // and this ensures nothing else can be served from disk even if the CSP
    // is later relaxed.
    panel.webview.options = { enableScripts: true, localResourceRoots: [vscode.Uri.file(PAGE_SCRIPT_ROOT)] };
    this.writeEditorPage(document, panel);
    this.redrawRenderPanelsOnOpen(document);

    panel.webview.onDidReceiveMessage((msg: WebviewMessage) => {
      // From a page this panel has written over since (#1217). Its row and
      // variable numbers are the old file's, so serving it would open whatever
      // the new file holds at that number. The editor's own map page numbers
      // itself as a render panel's does (#1055).
      // The editor's own map page (#1055) is its render panel's to answer
      // (`servePanel`, `answerOpenInNewPanel`).
      if (this._viewers.has(panel)) return;
      if (!msg || msg.page !== this._editorPages.get(panel)) return;
      if (this.bufrPages.owns(panel)) {
        const native = this.loadReader();
        if (native) void this.bufrPages.receive(panel, native, msg as unknown as Record<string, unknown>);
        return;
      }
      this.handleWebviewMessage(document, panel, msg);
    });
  }

  /** The number each editor page was last written with. The page sends it
   *  back on every message (#1217), as a render panel's page does (#1202). */
  private readonly _editorPages = new WeakMap<vscode.WebviewPanel, number>();

  /** The editors showing a BUFR file's page (#1998). */
  public readonly bufrPages = new BufrPages();

  /** The editors whose page is the map with the file's contents beside it
   *  (#1055), and what each draws. An editor not here shows the file's
   *  metadata page: a file with nothing to draw. */
  private readonly _viewers = new Map<vscode.WebviewPanel, ViewerField>();

  /** Whether `document` has a field to draw, and if so make `panel`, its
   *  editor, the map with the file's contents beside it (#1055). The list
   *  is up at once, and the first field that can be drawn then decodes in
   *  the background and is drawn: a GRIB file's first group at its first
   *  cell, a NetCDF file's or a store's first variable (#2293, the owner's
   *  judgement of #1055). A pick from the list before it is drawn wins. */
  private openViewer(
    document: FieldglassDocument,
    panel: vscode.WebviewPanel,
    format: string,
    // The document's handles, opened once by the caller, so a file that does
    // not open is reported once.
    handle: Handle | undefined,
    ncHandle: Handle | undefined,
  ): ViewerField | undefined {
    const native = loadNative();
    if (!native) return undefined;
    let field: ViewerField | undefined;
    if (format === "grib1" || format === "grib2") {
      const listed = handle ? listMessages(handle) : [];
      const drawable = listed.filter(messageIsRenderable);
      if (!handle || drawable.length === 0) return undefined;
      // A file of many fields draws its first once its list is up (#2293,
      // the owner's judgement of #1055): the first group, at its first cell.
      const first = drawable.length === 1 ? drawable[0] : firstDrawableMessage(listed, groupsOf(handle, listed.length));
      field = this.serveGribPanel(document, panel, handle, {
        shown: first ?? drawable[0],
        viewer: true,
        opening: drawable.length > 1,
      });
    } else if (sliceFile(format)) {
      let variables: VariableInfo[] = [];
      try {
        variables = ncHandle ? listVariables(native, ncHandle) : [];
      } catch (err) {
        console.error("[Fieldglass] Handle.variables failed:", err);
      }
      // Only one this build can read is drawn, or counts toward drawing
      // one at once; the list still shows the rest (#1136).
      const readables = variables.filter(readable);
      // A file of only coordinates, or of only variables this build can't
      // decode, is still the map page, saying so (#2293).
      if (readables.length === 0) {
        if (!ncHandle || !opensNothingOnMap(ncHandle, variables)) return undefined;
        field = this.openNetcdfRenderPanel(document, null, undefined, panel, true);
        if (!field) return undefined;
        this._viewers.set(panel, field);
        panel.onDidDispose(() => this._viewers.delete(panel));
        return field;
      }
      // The first that can be drawn is, once the list is up (#2293, the
      // owner's judgement of #1055); a click on the list before it is drawn
      // draws the row clicked instead.
      field = this.openNetcdfRenderPanel(document, readables[0].index, undefined, panel, false, readables.length > 1);
    }
    if (!field) return undefined;
    this._viewers.set(panel, field);
    panel.onDidDispose(() => this._viewers.delete(panel));
    return field;
  }

  /** Write `panel`'s editor page from the document's bytes as they are now,
   *  under a number of its own. Reads through the document's cached handles,
   *  opening them when there are none. The first write of a file with a
   *  field to draw makes the editor its map (#1055); after that, the map
   *  page is written again by its render panel's own builder, which a revert
   *  runs (`reloadDocument`), so this only opens the file's handles again. */
  private writeEditorPage(document: FieldglassDocument, panel: vscode.WebviewPanel): void {
    const viewing = this._viewers.has(panel);
    const native = this.loadReader();
    const header = document.bytes.slice(0, 32);
    // The whole buffer, not `header`: an HDF5 file may put its signature after
    // a userblock, up to 16 KiB in (#936), and a GRIB or BUFR message found
    // after other bytes is checked for `7777` where it says it ends, which
    // can be past that (#2245). The buffer is passed without a copy.
    const format = native ? native.detectBytes(document.bytes) : "unknown";
    // A BUFR file has a page of its own: reports, not fields (#1998).
    if (native && format === "bufr") {
      const page = (this._editorPages.get(panel) ?? -1) + 1;
      this._editorPages.set(panel, page);
      void this.bufrPages.show(panel, native, document.uri, document.bytes, page);
      return;
    }
    this.bufrPages.forget(panel);

    const handle = native ? this.openOrReuseHandle(document, format) : undefined;
    // One reader for the whole open. The handle is retained for rendering
    // anyway, and it answers for the metadata too, so the file is parsed and
    // copied once (#411).
    // A NetCDF or HDF5 file's, or a GeoTIFF's (#1980): the files drawn by
    // variables share the slice panel and this handle map.
    const ncHandle = native && sliceFile(format) ? this.openOrReuseNetcdfHandle(document) : undefined;
    if (viewing) return;
    // The metadata page is the editor's only while its file has nothing to
    // draw: a revert into a file that has becomes the map too (#1055).
    if (this.openViewer(document, panel, format, handle, ncHandle)) return;
    const messages = handle ? listMessages(handle) : undefined;
    let dataset: DatasetMeta | undefined;
    // A GeoTIFF with nothing to draw (imagery, or an image this build can't
    // read) has no description of its own, so its page is its list, each
    // image saying why it can't be drawn (#1980). So has a zipped Zarr store
    // whose arrays this build can't read (#2066).
    let contents: Inventory | undefined;
    if (native && ncHandle && (format === "geotiff" || format === "zarr")) {
      try {
        contents = sliceInventory(ncHandle, listVariablesOf(ncHandle), undefined, sliceFileOf(ncHandle).container);
      } catch (err) {
        console.error("[Fieldglass] listing the file failed:", err);
        // Left undefined: the page says there is nothing to list.
      }
    }
    if (native && format === "netcdf") {
      try {
        dataset = ncHandle?.metadata();
      } catch (err) {
        console.error("[Fieldglass] Handle.metadata failed:", err);
        // Leave `dataset` undefined; the renderer falls back to its
        // nothing-listed status line with the format badge intact.
      }
    }
    // A ZIP archive that held no Zarr store this build reads is shown as an
    // unreadable file is, with its first bytes, and the reason (#2066).
    const zipRefusal = format === "zarr" && !ncHandle ? this._zipRefusals.get(document.uri.toString()) : undefined;
    const pageFormat = zipRefusal === undefined ? format : "zip";
    const headerBytes = pageFormat === "unknown" || pageFormat === "zip" ? header : undefined;
    // Editing wiring (set_p1, undo/redo, save, webview script + input) is kept
    // intact for when general PDS field editing lands, but disabled at the
    // entry point so users see a coherent read-only viewer instead of a
    // single editable column.
    const editable = false;

    const page = (this._editorPages.get(panel) ?? -1) + 1;
    this._editorPages.set(panel, page);
    panel.webview.html = renderHtml(
      panel.webview,
      pageFormat,
      document.uri.fsPath,
      messages,
      dataset,
      headerBytes,
      editable,
      page,
      contents,
      zipRefusal,
      this.gridsNeeded(document, messages),
      { size: document.bytes.length, readerMissing: !native },
      dataset && ncHandle ? leftOutOf(ncHandle) : [],
    );
  }

  /** The file reader, the native addon, for the editor's page: `loadNative`,
   *  which tells the user once when the addon won't load. A test puts a
   *  loader that fails in its place, to see the page a user gets then
   *  (#1069). */
  public loadReader: () => FieldglassNative | undefined = loadNative;

  async saveCustomDocument(
    document: FieldglassDocument,
    _cancellation: vscode.CancellationToken
  ): Promise<void> {
    await vscode.workspace.fs.writeFile(document.uri, document.bytes);
  }

  async saveCustomDocumentAs(
    document: FieldglassDocument,
    destination: vscode.Uri,
    _cancellation: vscode.CancellationToken
  ): Promise<void> {
    await vscode.workspace.fs.writeFile(destination, document.bytes);
  }

  async revertCustomDocument(
    document: FieldglassDocument,
    _cancellation: vscode.CancellationToken
  ): Promise<void> {
    await document.revertFromDisk();
    this.reloadDocument(document);
  }

  async backupCustomDocument(
    document: FieldglassDocument,
    context: vscode.CustomDocumentBackupContext,
    _cancellation: vscode.CancellationToken
  ): Promise<vscode.CustomDocumentBackup> {
    const dest = context.destination;
    await vscode.workspace.fs.writeFile(dest, document.bytes);
    return {
      id: dest.toString(),
      delete: async () => {
        try {
          await vscode.workspace.fs.delete(dest);
        } catch {
          // backup file may already be gone
        }
      },
    };
  }

  // -------------------------------------------------------------------------
  // ICON grids (#1987, ADR-0019 D2)
  // -------------------------------------------------------------------------

  /** Where the grid files chosen for each grid are remembered, from
   *  `register`; none in a provider built without an extension context. */
  private _gridStore: RememberedGridFiles | undefined;

  /** Remember chosen grid files in `folder`, the extension's
   *  `globalStorageUri`. */
  public useGridStore(folder: string): void {
    this._gridStore = new RememberedGridFiles(folder);
  }

  /** What each GRIB2 document has had attached, by its URI string. The
   *  session can't be asked which grids it holds (owner decision 2 on #1987),
   *  so the extension keeps track: every handle opened on the document again
   *  is given the same files, once, and a file already attached is never
   *  attached again. Dropped with the document's last panel. */
  private readonly _gridsByDoc = new Map<string, DocumentGrids>();

  /** Give a GRIB2 handle just opened on `document` the coordinates its ICON
   *  fields need, and return the handle to use: `handle`, or a fresh one
   *  over the same bytes in its place, when `handle` was given files it must
   *  not keep. The first handle of a document looks for them, in ADR-0019
   *  D2's order after the session's own: the files remembered for the grid,
   *  then the files beside the document. Every later handle is given the
   *  files the first was.
   *
   *  While nothing is attached to `handle`, it is the same as a fresh
   *  session over the document, so the files are tried on it rather than on
   *  a scratch session and then attached again: each is read and checked
   *  once, and the index the attach builds is the one its listing uses
   *  (#2207). A session keeps what it takes, so when the files tried there
   *  are not the ones to keep, the handle is closed and a fresh one opened. */
  private prepareGridFiles(document: FieldglassDocument, handle: Handle): Handle {
    if (document.uri.scheme !== "file" || handle.format() !== "grib2") return handle;
    const key = document.uri.toString();
    const known = this._gridsByDoc.get(key);
    if (known) {
      for (const file of known.attached) attachGridFile(handle, file);
      return handle;
    }
    const grids: DocumentGrids = { attached: [], disagreeing: [] };
    this._gridsByDoc.set(key, grids);
    const native = loadNative();
    if (!native) return handle;
    let needed = unresolvedGrids(handle);
    if (needed.size === 0) return handle;
    // The files chosen for the grid before. One that no longer fits it, as
    // when it was replaced or moved, is forgotten, and the folder is looked
    // in instead.
    const store = this.readableGridStore();
    if (store) {
      for (const grid of needed.keys()) {
        const files = store.get(grid);
        if (!files) continue;
        // A file that can't be read now, as on a drive not mounted, is
        // passed over and kept: only one read and found not to fit is
        // forgotten.
        if (!files.every(canReadNow)) continue;
        if (grids.attached.length === 0) {
          if (attachAll(handle, files) && placedGrids(handle).has(grid)) {
            grids.attached.push(...files.filter((f, k) => files.indexOf(f) === k));
          } else {
            store.forget(grid);
            handle = reopened(native, document, handle);
          }
          continue;
        }
        const trial = tryGridFiles(native, document, files);
        if (trial.placed.has(grid)) {
          for (const file of files) attachTracked(handle, file, grids);
        } else {
          store.forget(grid);
        }
      }
      needed = unresolvedGrids(handle);
      if (needed.size === 0) return handle;
    }
    // The files beside it. Those that hold coordinates for its grids are
    // attached together where they agree; where they don't, the user is
    // asked which to use (owner decision 3 on #1987).
    const onHandle = grids.attached.length === 0;
    const beside = gridFilesBeside(native, document, onHandle ? handle : undefined);
    if (beside.found.length === 0) return handle;
    if (beside.agree) {
      if (onHandle) grids.attached.push(...beside.found);
      else for (const file of beside.found) attachTracked(handle, file, grids);
    } else {
      grids.disagreeing = beside.found;
      if (onHandle) handle = reopened(native, document, handle);
    }
    return handle;
  }

  /** The store, once it has been read: one that is no store at all is
   *  cleared and the user told. An entry it can't use is dropped on its own,
   *  and a later release's store is left alone (`RememberedGridFiles`). */
  private readableGridStore(): RememberedGridFiles | undefined {
    const store = this._gridStore;
    if (!store) return undefined;
    if (store.read().damaged) {
      store.clear();
      void reportProblem("warning", {
        summary: "Fieldglass: the remembered grid files couldn't be read, so they were forgotten. Choose Grid File… asks for them again.",
        details: `The file ${store.file} isn't one Fieldglass wrote.`,
      });
    }
    return store;
  }

  /** What the editor page says about the grids `document`'s fields wait
   *  for: each grid's name, what its coordinates are and where DWD
   *  publishes them, and the files beside the document that disagree. */
  private gridsNeeded(document: FieldglassDocument, messages: MessageListing[] | undefined): GridNeeded[] {
    const grids = new Map<string, GridNeeded>();
    for (const m of messages ?? []) {
      const g = m.unstructuredGrid;
      if (m.placement !== "grid_unresolved" || g == null) continue;
      const k = gridKey(g);
      const known = grids.get(k);
      if (known) {
        known.fields += 1;
        continue;
      }
      grids.set(k, {
        name: unstructuredGridName(g),
        reference: g.numberOfGridInReference,
        coordinates: gridCoordinates(g),
        fields: 1,
        disagreeing: [],
      });
    }
    const disagreeing = this._gridsByDoc.get(document.uri.toString())?.disagreeing ?? [];
    for (const g of grids.values()) g.disagreeing = disagreeing.map((f) => path.basename(f));
    return [...grids.values()];
  }

  /** Choose Grid File… (#1987): ask which files hold the coordinates of the
   *  grids `document`'s fields wait for, attach them, and draw again.
   *
   *  Where the files beside the document disagree, they are offered first,
   *  with Browse… for any other. Each chosen file is attached on its own,
   *  so one that fits no field is skipped and reported without failing the
   *  rest (ADR-0019 D2 step 5). Once a grid is placed, the files are
   *  remembered for it. */
  public async chooseGridFiles(document: FieldglassDocument): Promise<void> {
    const key = document.uri.toString();
    const asked = this._handlesByDoc.get(key);
    if (!asked) return;
    const waiting = unresolvedGrids(asked);
    if (waiting.size === 0) {
      void vscode.window.showInformationMessage("Fieldglass: every field in this file already has its grid.");
      return;
    }
    const names = [...waiting.values()].map(unstructuredGridName).join(", ");
    const disagreeing = this._gridsByDoc.get(key)?.disagreeing ?? [];
    const picked = await this.pickGridFiles(document, names, filesToChoose([...waiting.values()], "the"), disagreeing);
    if (!picked || picked.length === 0) return;
    // Asked again after the dialog: the document may have been closed, or
    // read from disk again, while it was open. Attached between the long
    // calls, which hold a handle the addon then won't change.
    const done = await this.offThread
      .between(() => this.attachChosen(document, picked))
      .catch((err: unknown) => {
        // The provider was disposed meanwhile.
        console.error("[Fieldglass] grid files not attached:", err);
        return undefined;
      });
    if (!done) return;
    const { after, skipped } = done;
    if (skipped.length > 0) {
      void reportProblem("warning", {
        summary: skipped.length === 1
          ? "Fieldglass: 1 file couldn't be used for this file's grid, and was skipped. Details has why."
          : `Fieldglass: ${skipped.length} files couldn't be used for this file's grid, and were skipped. Details has why.`,
        details: skipped.join("\n"),
      });
    } else if (after.size > 0) {
      const still = [...after.values()].map(unstructuredGridName).join(", ");
      void vscode.window.showInformationMessage(
        `Fieldglass: ${still} still needs more of its coordinates. Choose ${filesToChoose([...after.values()], "its")}.`,
      );
    }
    for (const panel of this._panelsByDoc.get(key) ?? []) this.writeEditorPage(document, panel);
    for (const [panel, doc] of this._renderPanelDocs) {
      if (doc === key) this._renderPanelBuilders.get(panel)?.();
    }
  }

  /** Attach the files the user chose to every handle drawing `document`, as
   *  it is now: its own, and any a render panel holds of its own (#1204).
   *  `undefined` when the document has no handle any more. The grids each
   *  choice places are remembered with the files that serve them. */
  private attachChosen(
    document: FieldglassDocument,
    picked: readonly string[],
  ): { after: Map<string, UnstructuredGridInfo>; skipped: string[] } | undefined {
    const key = document.uri.toString();
    const handle = this._handlesByDoc.get(key);
    if (!handle) return undefined;
    let grids = this._gridsByDoc.get(key);
    if (!grids) {
      grids = { attached: [], disagreeing: [] };
      this._gridsByDoc.set(key, grids);
    }
    const before = unresolvedGrids(handle);
    const handles = new Set<Handle>([handle]);
    for (const [panel, doc] of this._renderPanelDocs) {
      const held = doc === key ? this._renderPanelGates.get(panel)?.handle : undefined;
      if (held) handles.add(held);
    }
    const skipped: string[] = [];
    for (const file of picked) {
      if (grids.attached.includes(file)) continue;
      try {
        handle.attachGridFile(file);
      } catch (err) {
        skipped.push(`${path.basename(file)}: ${errorText(err)}`);
        continue;
      }
      grids.attached.push(file);
      for (const other of handles) if (other !== handle) attachGridFile(other, file);
    }
    const after = unresolvedGrids(handle);
    const native = loadNative();
    const store = document.uri.scheme === "file" ? this.readableGridStore() : undefined;
    for (const grid of before.keys()) {
      if (after.has(grid) || !store || !native) continue;
      store.remember(grid, filesServing(native, document, grids.attached, grid));
    }
    if (after.size < before.size) grids.disagreeing = [];
    return { after, skipped };
  }

  /** The files the user picks for `names`, which are `what`: from
   *  `disagreeing` first when there are any, else from the file dialog. */
  private async pickGridFiles(
    document: FieldglassDocument,
    names: string,
    what: string,
    disagreeing: readonly string[],
  ): Promise<string[] | undefined> {
    const browse = async (): Promise<string[] | undefined> => {
      const uris = await vscode.window.showOpenDialog({
        canSelectFiles: true,
        canSelectFolders: false,
        canSelectMany: true,
        defaultUri: vscode.Uri.joinPath(document.uri, ".."),
        openLabel: "Use as Grid",
        title: chooseFilesTitle(what, names),
      });
      return uris?.filter((u) => u.scheme === "file").map((u) => u.fsPath);
    };
    if (disagreeing.length === 0) return browse();
    const items: Array<vscode.QuickPickItem & { file: string | null }> = [
      ...disagreeing.map((file) => ({ label: path.basename(file), description: path.dirname(file), file })),
      { label: "Browse…", description: "Choose other files", file: null },
    ];
    const chosen = await vscode.window.showQuickPick(items, {
      canPickMany: true,
      title: `Choose the grid files for ${names}`,
      placeHolder: "These files in the folder hold coordinates for this grid, and some of them disagree. Pick the ones to use.",
    });
    if (!chosen || chosen.length === 0) return undefined;
    const files = chosen.flatMap((c) => (c.file === null ? [] : [c.file]));
    if (chosen.some((c) => c.file === null)) files.push(...((await browse()) ?? []));
    return files;
  }

  /** Choose Grid File… from the Command Palette: for the GRIB file in the
   *  active editor. */
  public async chooseGridFilesForActive(): Promise<void> {
    const input = vscode.window.tabGroups.activeTabGroup.activeTab?.input;
    const uri = input instanceof vscode.TabInputCustom ? input.uri : undefined;
    const document = uri ? this._editorDocs.get(uri.toString()) : undefined;
    const handle = document ? this._handlesByDoc.get(document.uri.toString()) : undefined;
    if (!document || !handle || unresolvedGrids(handle).size === 0) {
      void vscode.window.showInformationMessage(
        "Fieldglass: Choose Grid File… is for an open GRIB2 file with an ICON field whose grid isn't open.",
      );
      return;
    }
    await this.chooseGridFiles(document);
  }

  /** Fieldglass: Forget Remembered Grid Files. Files already attached to an
   *  open file stay attached until it is closed. */
  public forgetGridFiles(): void {
    const forgotten = this._gridStore?.clear() ?? 0;
    void vscode.window.showInformationMessage(
      forgotten === 1
        ? "Fieldglass: forgot the grid files chosen for 1 grid. Open files keep theirs until closed."
        : `Fieldglass: forgot the grid files chosen for ${forgotten} grids. Open files keep theirs until closed.`,
    );
  }

  // -------------------------------------------------------------------------
  // Edit pipeline
  // -------------------------------------------------------------------------

  private handleWebviewMessage(
    document: FieldglassDocument,
    panel: vscode.WebviewPanel,
    msg: WebviewMessage
  ): void {
    switch (msg.type) {
      case "ready":
        // Webview just finished mounting; push the current state so its
        // inputs are guaranteed to reflect document.bytes.
        this.postCurrentMessages(panel, document, msg.page);
        return;
      case "edit-p1":
        if (!isNonNegativeInt(msg.messageIndex) || !isNonNegativeInt(msg.value)) return;
        this.applyP1Edit(document, msg.messageIndex, msg.value);
        return;
      case "chooseGridFile":
        void this.chooseGridFiles(document);
        return;
      case "openWith":
        // The page of a file Fieldglass can't read offers the other editors
        // (#1069). VS Code's Reopen Editor With… acts on the active editor,
        // which is this one: its button was just pressed.
        void vscode.commands.executeCommand(REOPEN_WITH_COMMAND);
        return;
    }
  }

  /** Export one GRIB message's decoded field to a CSV file the user picks.
   *  Asks for the layout (long `lat,lon,value` or a 2-D matrix), guards a
   *  very large export behind a confirm, then writes the CSV to disk. (The
   *  whole field is serialized to bytes in one pass — not streamed.)
   *
   *  Only a render panel asks (#1039, #1702): the message table has no Export
   *  CSV of its own. */
  private async handleExportCsv(
    document: FieldglassDocument,
    messageIndex: number,
    // Asked from a render panel with Compare on: the CSV is Field A's.
    fieldA: boolean,
    // The handle the panel holds, which outlives the document's editor (#1338).
    panelHandle: () => Handle | undefined,
  ): Promise<void> {
    const handle = panelHandle();
    if (!handle) {
      // A panel is on a GRIB file whatever happened to its handle, so it says
      // what is missing, as a slice panel does.
      void vscode.window.showErrorMessage("Fieldglass: CSV export is available only for an open message.");
      return;
    }
    await this.whileHeld(handle, () =>
      this.exportMessageCsv(document, handle, messageIndex, fieldA, this.unrevertedSince(document.uri)),
    );
  }

  /** How many times each document has been read from disk again (File: Revert
   *  File, #1219). A handle map entry cannot say so: it is also dropped when
   *  the document's last panel closes, which leaves an export in flight valid. */
  private readonly _reverts = new Map<string, number>();

  /** A check, for an export about to ask the user something, of whether the
   *  document has been reverted since: the field it chose belongs to the old
   *  file. Always true for a store, which cannot be reverted. */
  private unrevertedSince(uri: vscode.Uri | undefined): () => boolean {
    if (!uri) return () => true;
    const key = uri.toString();
    const at = this._reverts.get(key) ?? 0;
    return () => (this._reverts.get(key) ?? 0) === at;
  }

  /** Hold `handle` open until `run` settles (#1204): an export asks for its
   *  layout before it reads, and the file's last panel can close meanwhile. */
  private async whileHeld(handle: Handle, run: () => Promise<void>): Promise<void> {
    const lease = {};
    this.leases.hold(handle, lease);
    try {
      await run();
    } finally {
      this.leases.release(handle, lease);
    }
  }

  private async exportMessageCsv(
    document: FieldglassDocument,
    handle: Handle,
    messageIndex: number,
    fieldA: boolean,
    current: () => boolean,
  ): Promise<void> {
    // The long layout only where Rust says this message's grid takes it: its
    // family places its points (#945). A message it cannot answer for is
    // offered the matrix.
    let longCsv = false;
    let placed = false;
    let label: string | null = null;
    // Named as its PNG is (#1039), from the file the message is in.
    const source: PanelSource = { kind: "message", name: sourceName(document.uri) };
    let name = composeExportName({ index: messageIndex, parameter: null }, source, "csv");
    try {
      const meta = handle.messageListing(messageIndex);
      longCsv = meta.supports.longCsv;
      placed = offersOverlays(meta.placement);
      label = meta.grid ? meta.grid.label : null;
      name = composeExportName(meta, source, "csv");
    } catch {
      // The export below reports what is wrong with the message.
    }
    const format = await this.pickCsvFormat(longCsv, placed, label, fieldA);
    if (!format) return;
    if (!current()) return refuseChangedExport();

    const csv = await this.writeCsv(handle, messageIndex, format);
    if (!csv) return;

    await this.saveCsv(csv, vscode.Uri.joinPath(document.uri, ".."), name, current);
  }

  /** How long a CSV export runs before a notification offers to cancel it
   *  (#1060): VS Code's guidance keeps notification progress for long work,
   *  and under ten seconds the wait is short enough not to need one. Public
   *  for tests. */
  public csvNoticeAfterMs = 10_000;

  /** `field` as CSV, made off the host's thread (#1060), or `undefined` when
   *  it failed (the user is told) or the user canceled it. */
  private async writeCsv(handle: Handle, field: GridField, format: "matrix" | "long"): Promise<Uint8Array | undefined> {
    try {
      return await afterDelayCancellable(
        "Fieldglass: exporting CSV",
        this.csvNoticeAfterMs,
        (signal) => this.offThread.run(handle, "exportCsv", [field, format], signal),
      );
    } catch (err) {
      if (isCanceled(err)) return undefined;
      void vscode.window.showErrorMessage(
        `Fieldglass: CSV export failed: ${errorText(err)}`
      );
      return undefined;
    }
  }

  /** Ask for a CSV layout (long / matrix). Returns the chosen format, or
   *  `undefined` if the user canceled. Shared by the GRIB and NetCDF export
   *  commands.
   *
   *  `longCsv` is the field's `GridSupport.longCsv` (#945). Without it the
   *  long layout is not offered, and the prompt says why, rather than being
   *  offered and then refused. `placed` picks the reason: a field nothing
   *  places has no position anywhere, where a placed one is only not yet
   *  supported for its family, `label`, which it names as the panel's
   *  "Not available" line does (#1057). */
  private async pickCsvFormat(
    longCsv: boolean,
    placed: boolean,
    label: string | null,
    fieldA = false,
  ): Promise<"matrix" | "long" | undefined> {
    const matrix = { label: "Matrix — a 2-D grid of values", format: "matrix" as const };
    const pick = await vscode.window.showQuickPick(
      longCsv
        ? [{ label: "Long — one lat,lon,value row per grid point", format: "long" as const }, matrix]
        : [matrix],
      {
        // With Compare on the panel shows the combined map, but the CSV
        // holds Field A (#1039), and the prompt says so before anything is
        // written.
        placeHolder: [
          fieldA ? CSV_FIELD_A_NOTE : "",
          longCsv ? "CSV layout" : `CSV layout. ${placed ? noLongCsvNote(label) : UNPLACED_LONG_CSV_NOTE}`,
        ].filter((s) => !!s).join(" "),
      }
    );
    return pick?.format;
  }

  /** Confirm a large export, prompt for a destination, and write the CSV.
   *  Shared by the GRIB and NetCDF export commands. The dialog starts in
   *  `exportDir` on `defaultName`, as the PNG export's does (#1039). */
  private async saveCsv(
    csv: Uint8Array,
    exportDir: vscode.Uri,
    defaultName: string,
    // Whether `csv` still comes from the file the panel shows (#1219).
    current: () => boolean,
  ): Promise<void> {
    // Guard a large export: writing tens of megabytes is slow and easy to do
    // by accident on a big grid, so confirm above the size the user set,
    // 50 MB unless they set another (#1062). `csv` already holds the UTF-8
    // bytes (from napi), so this is the exact write size — no scan or
    // re-encode of a JS string (#341).
    const bytes = csv.length;
    if (bytes > csvWarnBytes()) {
      const proceed = await vscode.window.showWarningMessage(
        `The exported CSV is ${csvSizeText(bytes)}. Export anyway?`,
        { modal: true },
        "Export"
      );
      if (proceed !== "Export") return;
      if (!current()) return refuseChangedExport();
    }

    const dest = await saveDestination(
      await vscode.window.showSaveDialog({
        defaultUri: vscode.Uri.joinPath(exportDir, sanitizeExportName(defaultName, "csv")),
        filters: { "CSV files": ["csv"] },
        saveLabel: "Export CSV",
      }),
      "csv",
    );
    if (!dest) return;
    if (!current()) return refuseChangedExport();

    try {
      await vscode.workspace.fs.writeFile(dest, csv);
    } catch (err) {
      void vscode.window.showErrorMessage(
        `Fieldglass: could not write CSV: ${errorText(err)}`
      );
      return;
    }
    void vscode.window.showInformationMessage(
      `Fieldglass: exported CSV to ${dest.fsPath}`
    );
  }

  /** Export the currently-viewed NetCDF slice as CSV (from the render panel's
   *  "Export CSV…" button). `spec` is the live slice the panel drives. */
  public async handleExportSliceCsv(
    subject: SlicePanelSubject,
    spec: { variableIndex: number; yDim: number; xDim: number; sliceIndices: number[] },
    // Asked with Compare on: the CSV is Field A's slice.
    fieldA = false,
  ): Promise<void> {
    const handle = subject.handle();
    if (!handle) {
      void vscode.window.showErrorMessage(
        "Fieldglass: CSV export is available only for an open slice."
      );
      return;
    }
    await this.whileHeld(handle, () =>
      this.exportSliceCsv(subject, handle, spec, fieldA, this.unrevertedSince(subject.document)),
    );
  }

  private async exportSliceCsv(
    subject: SlicePanelSubject,
    handle: Handle,
    spec: { variableIndex: number; yDim: number; xDim: number; sliceIndices: number[] },
    fieldA: boolean,
    current: () => boolean,
  ): Promise<void> {
    // As for a GRIB message: the long layout only where the slice's grid
    // takes it (#945).
    let longCsv = false;
    let placed = false;
    let label: string | null = null;
    try {
      const grid = handle.sliceGrid(axesOf(spec));
      longCsv = grid.supports.longCsv;
      placed = offersOverlays(grid.placement);
      label = grid.label;
    } catch {
      // The export below reports what is wrong with the slice.
    }
    const format = await this.pickCsvFormat(longCsv, placed, label, fieldA);
    if (!format) return;
    if (!current()) return refuseChangedExport();

    let listed: VariableInfo[] = [];
    try {
      listed = listVariablesOf(handle);
    } catch {
      // The export below reports what is wrong with the slice.
    }
    const csv = await this.writeCsv(handle, sliceOf(spec, listed), format);
    if (!csv) return;

    // Named as the PNG of this slice is (#1039, #1112).
    let variable: VariableInfo | undefined;
    try {
      variable = handle.variables().find((v) => v.index === spec.variableIndex);
    } catch {
      // Named by the variable's index below.
    }
    const name = sliceExportName(variable, spec, subject.source, "csv", axisReader(handle, spec.variableIndex));
    await this.saveCsv(csv, subject.exportDir, name, current);
  }

  /** Save a PNG the render panel composited (#243). The webview sends a
   *  `data:image/png;base64,…` URL and a suggested name; we validate both,
   *  decode the image, and write it where the user picks.
   *
   *  Returns how it ended so the caller can tell the panel. The panel sets
   *  "Exporting PNG…" when it posts the image and has no other way to learn
   *  the outcome — the save dialog and the result notification both live on
   *  this side — so without a reply that status sits there for good, reading
   *  as a still-running export even after a save or a cancel. */
  public async handleExportPng(
    // The directory a "Save as…" dialog starts in. A document panel passes its
    // file's parent; a Zarr panel passes the store, because a store *is* a
    // directory and that is where a user expects an export to land.
    exportDir: vscode.Uri,
    msg: { dataUrl?: unknown; defaultName?: unknown; view?: unknown },
    // Whether the image still comes from the file the panel shows (#1315).
    // Omitted for a source that cannot be reverted.
    current: () => boolean = () => true,
  ): Promise<PngExportOutcome> {
    const prefix = "data:image/png;base64,";
    if (typeof msg.dataUrl !== "string" || !msg.dataUrl.startsWith(prefix)) {
      const reason = "PNG export produced no image (render the field first).";
      void vscode.window.showErrorMessage(`Fieldglass: ${reason}`);
      return { status: "failed", reason };
    }
    let buffer: Buffer;
    try {
      buffer = Buffer.from(msg.dataUrl.slice(prefix.length), "base64");
    } catch {
      const reason = "could not decode the exported image.";
      void vscode.window.showErrorMessage(`Fieldglass: ${reason}`);
      return { status: "failed", reason };
    }
    const name = sanitizePngName(
      typeof msg.defaultName === "string" ? msg.defaultName : "render.png"
    );
    const dest = await saveDestination(
      await vscode.window.showSaveDialog({
        defaultUri: vscode.Uri.joinPath(exportDir, name),
        filters: { "PNG image": ["png"] },
        saveLabel: "Export PNG",
      }),
      "png",
    );
    if (!dest) return { status: "canceled" };
    if (!current()) {
      refuseChangedExport();
      return { status: "failed", reason: "the file changed while the export was waiting. Export again." };
    }
    // The view drawn goes into the PNG (#1528), so the picture can be opened
    // again as it was. Its source is named relative to the PNG, or by its
    // file name alone, never by a path that would carry the user's folders
    // with a picture they share. One the addon refuses still leaves a
    // picture to save, and the user is told it carries no view rather than
    // left to find out.
    if (typeof msg.view === "object" && msg.view !== null) {
      const view = msg.view as ViewSpec;
      const source = view.source ? { ...view.source, uri: pngSource(view.source.uri, dest) } : view.source;
      const native = loadNative();
      try {
        if (!native) throw new Error(`the native module ${nativeBinaryName()} could not be loaded`);
        buffer = Buffer.from(native.pngWithView(buffer, { ...view, source }));
      } catch (err) {
        void vscode.window.showWarningMessage(`Fieldglass: the PNG is exported without its view: ${errorText(err)}`);
      }
    }
    try {
      await vscode.workspace.fs.writeFile(dest, buffer);
    } catch (err) {
      const reason = `could not write PNG: ${errorText(err)}`;
      void vscode.window.showErrorMessage(`Fieldglass: ${reason}`);
      return { status: "failed", reason };
    }
    void vscode.window.showInformationMessage(`Fieldglass: exported PNG to ${dest.fsPath}`);
    return { status: "saved", path: dest.fsPath };
  }

  /** Copy View as JSON and Save View… (#1528): the view the page sent, a
   *  ViewSpec, written through the addon's `writeView`, which refuses one a
   *  reader would, so what lands on the clipboard or on disk always opens.
   *
   *  A saved view names its source relative to the view file when the
   *  source sits in the view's folder or below it, so a folder holding both
   *  can be moved or shared whole. Anything else keeps its full URI.
   *
   *  `defaultName` is the PNG name the page offers, with its extension
   *  swapped. */
  public async handleViewRequest(
    kind: "copyView" | "saveView",
    dir: vscode.Uri,
    msg: { view?: unknown; defaultName?: unknown },
  ): Promise<ViewOutcome> {
    const fail = (reason: string): ViewOutcome => {
      void vscode.window.showErrorMessage(`Fieldglass: ${reason}`);
      return { status: "failed", reason };
    };
    const native = loadNative();
    if (!native) return fail(`the native module ${nativeBinaryName()} could not be loaded.`);
    if (typeof msg.view !== "object" || msg.view === null) return fail("the panel sent no view to write.");
    const view = msg.view as ViewSpec;
    const write = (v: ViewSpec): string | ViewOutcome => {
      try {
        return native.writeView(v);
      } catch (err) {
        return fail(`the view could not be written: ${errorText(err)}`);
      }
    };
    if (kind === "copyView") {
      const text = write(view);
      if (typeof text !== "string") return text;
      await vscode.env.clipboard.writeText(text);
      void vscode.window.showInformationMessage("Fieldglass: copied the view as JSON.");
      return { status: "copied" };
    }
    const png = typeof msg.defaultName === "string" ? msg.defaultName : "view";
    const name = sanitizeExportName(png.replace(/\.png$/i, ""), "fgview.json");
    const dest = await saveDestination(
      await vscode.window.showSaveDialog({
        defaultUri: vscode.Uri.joinPath(dir, name),
        filters: { "Fieldglass view": ["json"] },
        saveLabel: "Save View",
      }),
      "fgview.json",
    );
    if (!dest) return { status: "canceled" };
    const source = view.source ? { ...view.source, uri: relativeSource(view.source.uri, dest) } : view.source;
    const text = write({ ...view, source });
    if (typeof text !== "string") return text;
    try {
      await vscode.workspace.fs.writeFile(dest, Buffer.from(text, "utf8"));
    } catch (err) {
      return fail(`could not write the view: ${errorText(err)}`);
    }
    void vscode.window.showInformationMessage(`Fieldglass: saved the view to ${dest.fsPath}`);
    return { status: "saved", path: dest.fsPath };
  }

  /** Open View… (#1528): open a `.fgview.json` file, or the view a PNG
   *  exported by Fieldglass carries, in a render panel of its own, drawn as
   *  it was saved. `file` is the Explorer's clicked file; without one, a
   *  picker asks.
   *
   *  The view is untrusted data. Its source is read through the same
   *  allowlist as a panel restored after a reload, a relative source is
   *  resolved against the view file's folder, and a refusal is said in a
   *  message, never acted on. Returns the panel opened, for a test, or
   *  nothing when none was. */
  public async openViewFile(file?: unknown): Promise<vscode.WebviewPanel | undefined> {
    let uri = file instanceof vscode.Uri ? file : undefined;
    if (!uri) {
      const picked = await vscode.window.showOpenDialog({
        canSelectMany: false,
        filters: { "Fieldglass view": ["json", "png"] },
        openLabel: "Open View",
      });
      uri = picked?.[0];
    }
    if (!uri) return undefined;
    const refuse = (reason: string): undefined => {
      void vscode.window.showErrorMessage(`Fieldglass: ${reason}`);
      return undefined;
    };
    const native = loadNative();
    if (!native) return refuse(`the native module ${nativeBinaryName()} could not be loaded.`);
    const name = path.posix.basename(uri.path);
    let spec: ViewSpec | null;
    try {
      const bytes = await vscode.workspace.fs.readFile(uri);
      spec = /\.png$/i.test(uri.path) ? native.viewInPng(bytes) : native.readView(Buffer.from(bytes).toString("utf8"));
    } catch (err) {
      return refuse(`${name} could not be opened as a view: ${errorText(err)}`);
    }
    if (!spec) return refuse(`${name} carries no Fieldglass view.`);
    if (!spec.source) return refuse(`the view in ${name} does not say which file it draws.`);
    const resolved = resolveViewSource(spec.source.uri, uri);
    if (typeof resolved !== "string") return refuse(`the view in ${name} ${resolved.reason}`);
    const shown: ViewSpec = { ...spec, source: { ...spec.source, uri: resolved } };
    const panel = vscode.window.createWebviewPanel(
      FieldglassEditorProvider.renderViewType,
      name,
      { viewColumn: vscode.ViewColumn.Active, preserveFocus: false },
      { enableScripts: true, retainContextWhenHidden: false, localResourceRoots: [vscode.Uri.file(PAGE_SCRIPT_ROOT)] },
    );
    // The provider finds the file and the field from the record; the page
    // takes the ViewSpec itself, which it reads against its own variables.
    await this.restoreRenderPanel(panel, recordOfView(shown), shown);
    // A view that names its file by name alone (a PNG does when no relative
    // path reaches the file) is opened on the file of that name beside it,
    // which may be another file than the one it was drawn from. A GRIB
    // message is still matched by its identity, but a variable is matched by
    // its name, so the user is told which file was opened.
    // Not over a refusal, whose page says what went wrong and runs no script.
    if (isBareName(spec.source.uri) && panel.webview.options.enableScripts !== false) {
      void vscode.window.showWarningMessage(
        `Fieldglass: the view in ${name} names its file by name only (${decodedName(spec.source.uri)}), so it opened ${vscode.Uri.parse(resolved).fsPath}. If that is not the file the view was drawn from, the picture is not the one saved.`,
      );
    }
    return panel;
  }

  /**
   * Pop a separate webview tab beside the table view that paints the
   * decoded grid at full resolution. Each render gets its own tab so
   * users can compare messages side-by-side.
   *
   * The panel script never decodes the values itself — every paint runs
   * via `handle.renderGrid(meta.index, options)` on the provider
   * side and ships paint-ready RGBA bytes over postMessage. Picker
   * changes (projection / resampling / range / flip-y) flow back as
   * `rerenderRequest` and trigger a fresh `renderGrid` call.
   */
  public openRenderPanel(
    document: FieldglassDocument,
    meta: MessageListing,
    handle: Handle,
    // The view to start from: the editor's, for "Open in New Panel" (#1055).
    seed?: object,
  ): void {
    const panel = vscode.window.createWebviewPanel(
      FieldglassEditorProvider.renderViewType,
      gribTabTitle(meta, sourceName(document.uri)),
      { viewColumn: vscode.ViewColumn.Beside, preserveFocus: false },
      { enableScripts: true, retainContextWhenHidden: false, localResourceRoots: [vscode.Uri.file(PAGE_SCRIPT_ROOT)] }
    );
    this.serveGribPanel(document, panel, handle, { shown: meta, seed });
  }

  /** Open a render panel again after a window reload (#1065), from the view
   *  its page saved. VS Code keeps a panel's saved state through the reload
   *  and hands it back here with the panel; the page reads the same state
   *  when it loads, and restores its controls from it as it does when its
   *  tab is shown again.
   *
   *  The view names the file or store and the field. The file is read again
   *  from disk, so a file changed meanwhile is the one drawn: a message is
   *  found by its identity, a variable by its name. One the file no longer
   *  holds is not replaced by a guess: the panel opens asking for a pick, as
   *  a panel does whose file changed under it. A view that cannot be opened
   *  at all (no file, a file that no longer reads, a view saved by a newer
   *  Fieldglass) leaves a page that says why, never an empty one. */
  public async restoreRenderPanel(panel: vscode.WebviewPanel, state: unknown, seed?: object): Promise<void> {
    const refuse = (reason: string): void => {
      panel.webview.options = { enableScripts: false, localResourceRoots: [] };
      panel.webview.html = unrestorableHtml(reason);
    };
    const read = readViewRecord(state);
    if (read.status === "none") return refuse("This panel saved no view to open again.");
    if (read.status === "newer") {
      return refuse(
        `This panel's view was saved by a newer version of Fieldglass (view version ${read.version}; this one reads ${VIEW_RECORD_VERSION}). Update Fieldglass to open it.`,
      );
    }
    if (read.status === "malformed") return refuse(`This panel's view could not be read: ${read.reason}.`);
    const record = read.record;
    const named = (state as { source?: { kind?: unknown } }).source;
    if (!record.source) {
      return refuse(
        named && typeof named === "object"
          ? `This panel's view names a source of kind ${JSON.stringify(named.kind)}, which this version of Fieldglass cannot open.`
          : "This panel's view does not say which file it drew.",
      );
    }
    const native = loadNative();
    if (!native) return refuse(`The Fieldglass native module ${nativeBinaryName()} could not be loaded.`);
    let uri: vscode.Uri;
    try {
      uri = vscode.Uri.parse(record.source.uri);
    } catch (err) {
      return refuse(`This panel's view names its file as ${JSON.stringify(record.source.uri)}, which is not a URI: ${errorText(err)}`);
    }
    const name = sourceName(uri);
    // Only a file on the machine the extension runs on: a saved view is
    // data, and one naming a web address, another extension's scheme or
    // another host's share is not opened on its say-so (#1528). A store is
    // opened by its path, which only a file URI has.
    const schemes = record.source.kind === "store" ? STORE_SCHEMES : FILE_SCHEMES;
    if (!schemes.includes(uri.scheme)) {
      return refuse(
        `This panel's view names ${record.source.kind === "store" ? "a Zarr store" : "a file"} at ${JSON.stringify(record.source.uri)}, and Fieldglass opens a view again only from ${schemes.map((x) => `${x}:`).join(" or ")}.`,
      );
    }
    if (!isLocalFile(uri)) {
      return refuse(
        `This panel's view names ${record.source.kind === "store" ? "a Zarr store" : "a file"} on the host ${JSON.stringify(uri.authority)}, and Fieldglass opens a view again only from a file on this machine.`,
      );
    }
    uri = localFile(uri);
    // A view may name any regular file on this machine (ADR-0023 decision
    // 10), and nothing else: a device such as /dev/zero would be read
    // without end, and a FIFO would hang the read. A store is a folder.
    let type: vscode.FileType | undefined;
    try {
      type = (await vscode.workspace.fs.stat(uri)).type;
    } catch {
      // Gone or unreadable: the read below says so in its own words.
      type = undefined;
    }
    const wanted = record.source.kind === "store" ? vscode.FileType.Directory : vscode.FileType.File;
    if (type !== undefined && (type & wanted) === 0) {
      return refuse(
        record.source.kind === "store"
          ? `This panel's view names ${name} as a Zarr store, and it is not a folder.`
          : `This panel's view names ${name}, which is not a regular file, and Fieldglass opens a view only from one.`,
      );
    }
    panel.webview.options = { enableScripts: true, localResourceRoots: [vscode.Uri.file(PAGE_SCRIPT_ROOT)] };
    if (record.source.kind === "store") {
      const key = uri.toString();
      if (!this._zarrHandlesByStore.has(key)) {
        let handle: Handle;
        try {
          handle = native.openStore(uri.fsPath);
        } catch (err) {
          return refuse(`The Zarr store ${name} could not be opened again: ${errorText(err)}`);
        }
        this.offThread.register(handle, { store: uri.fsPath });
        this._zarrHandlesByStore.set(key, handle);
      }
      const handle = this._zarrHandlesByStore.get(key)!;
      const variables = listVariablesOf(handle);
      const readables = variables.filter(readable);
      // The store's own page opens as Open Zarr Store opens it: on its one
      // variable, or on its list, whose ready asks for the variable the
      // view names. A panel of its own opens on that variable.
      const viewer = record.page?.viewer === true;
      const at = restoredVariableIndex(variables, record.selection);
      const index = viewer
        ? (readables.length === 1 ? readables[0].index : null)
        : at.index ?? readables[0]?.index ?? null;
      if (index !== null || viewer) {
        // A store with nothing to draw reopens on its page saying so (#2293).
        const nothing = viewer && readables.length === 0 && opensNothingOnMap(handle, variables);
        this.openZarrRenderPanel(uri, index, { viewer, panel, lost: viewer ? undefined : at.lost, why: at.why, seed, nothing });
      }
      if (!this._panelsByStore.get(key)?.has(panel)) {
        if (!this._panelsByStore.has(key)) this._zarrHandlesByStore.delete(key);
        refuse(`The Zarr store ${name} no longer has a variable to draw.`);
      }
      return;
    }
    // The editor's document when the file is open in one, so the panel
    // draws from its bytes and handle rather than a second copy of the file.
    let document: FieldglassDocument;
    const open = this._editorDocs.get(uri.toString());
    if (open) document = open;
    else {
      try {
        document = await FieldglassDocument.create(uri);
      } catch (err) {
        return refuse(`The file ${name} could not be read again: ${errorText(err)}`);
      }
    }
    const key = document.uri.toString();
    const format = native.detectBytes(document.bytes);
    // The document's own handle when its editor is open; otherwise one of
    // the panel's own, which its gate closes with the panel (#1204).
    const opened = (cache: Map<string, Handle>): Handle | string => {
      const cached = cache.get(key);
      if (cached) return cached;
      try {
        // Given its grid's files first, which may put a fresh handle in its
        // place (`prepareGridFiles`).
        const handle = this.prepareGridFiles(document, native.open(document.bytes));
        // Its file, for the worker thread that draws it (#1060).
        this.offThread.register(handle, { bytes: document.bytes });
        // A render panel's own handle, with no editor on the document: what
        // it was given is not the document's to replay, so an editor opened
        // later looks for the grid's files again.
        if (!this._panelsByDoc.get(key)?.size) this._gridsByDoc.delete(key);
        return handle;
      } catch (err) {
        return `The file ${name} could not be opened again: ${errorText(err)}`;
      }
    };
    if (format === "grib1" || format === "grib2") {
      const handle = opened(this._handlesByDoc);
      if (typeof handle === "string") return refuse(handle);
      const listed = listMessages(handle);
      const drawable = listed.filter(messageIsRenderable);
      const again = restoredMessage(drawable, record.selection);
      const shown = again === undefined ? drawable[0] : listed.find((m) => m.index === again);
      if (!shown) {
        if (!this._handlesByDoc.has(key)) handle.close();
        return refuse(`The file ${name} no longer has a message to draw.`);
      }
      panel.title = gribTabTitle(shown, name);
      this.serveGribPanel(document, panel, handle, { shown, gone: again === undefined, seed });
      return;
    }
    const sliced = sliceFile(format);
    if (sliced) {
      const handle = opened(this._netcdfHandlesByDoc);
      if (typeof handle === "string") return refuse(handle);
      const variables = listVariablesOf(handle);
      const at = restoredVariableIndex(variables, record.selection);
      const done = this.openSliceRenderPanel(
        {
          handle: () => this._netcdfHandlesByDoc.get(key),
          exportDir: vscode.Uri.joinPath(document.uri, ".."),
          container: sliced.container,
          noun: "file",
          source: name,
          document: document.uri,
          origin: { kind: "file", uri: key },
        },
        handle,
        at.index ?? variables.find(readable)?.index ?? null,
        { panel, lost: at.lost, why: at.why, seed },
      );
      if (!done) {
        if (!this._netcdfHandlesByDoc.has(key)) handle.close();
        return refuse(`The file ${name} no longer has a variable to draw.`);
      }
      return;
    }
    return refuse(`The file ${name} is no longer a file Fieldglass draws (it reads as ${format}).`);
  }

  /** Draw `target` from `reader` with `options`, or hand back the picture
   *  `last` holds when it is that one: the same file's handle, the same
   *  field and the same options (#1065). A render panel's page is loaded
   *  again every time its tab is shown, and asks for the picture it had,
   *  which drew the same pixels again from scratch. Only the last picture
   *  is kept, so a panel holds one at most; it goes with the panel. */
  private async renderOnce(
    last: LastDrawn,
    reader: Handle,
    target: GridTarget,
    options: RenderOptions,
    signal: AbortSignal,
  ): Promise<RenderedGrid> {
    // Another file's `b` (#1070) is told apart by its handle, which is no JSON.
    const fileB = typeof target === "object" && "fileB" in target ? target.fileB : undefined;
    const key = JSON.stringify([target, options], (k, v: unknown) => (k === "fileB" ? undefined : v));
    const kept = last.kept;
    if (kept && kept.reader === reader && kept.fileB === fileB && kept.key === key) return kept.rendered;
    const rendered = await this.offThread.run(reader, "renderGrid", [target, options], signal);
    last.kept = { reader, fileB, key, rendered };
    return rendered;
  }

  /** What VS Code asks to open a render panel again after a window reload
   *  (#1065). Registered for {@link FieldglassEditorProvider.renderViewType}. */
  public readonly renderPanelSerializer: vscode.WebviewPanelSerializer = {
    deserializeWebviewPanel: async (panel, state) => {
      try {
        await this.restoreRenderPanel(panel, state);
      } catch (err) {
        // Said on the page, not left as a blank panel.
        console.error("[Fieldglass] restoring a render panel failed:", err);
        panel.webview.options = { enableScripts: false, localResourceRoots: [] };
        panel.webview.html = unrestorableHtml(`This panel could not be opened again: ${errorText(err)}`);
      }
    },
  };

  /** The view type of every render panel, the Zarr store's page included,
   *  which `package.json` names in `onWebviewPanel:` so a reload activates
   *  the extension to open them again. */
  public static readonly renderViewType = "fieldglass.render";

  /** Draw GRIB messages of `document` in `panel`: a render panel of its own,
   *  or the editor's own page (#1055), which lists the file's messages beside
   *  the map (`viewer`) and draws whichever is picked from the list, in place.
   *  `shown` is the message drawn first; `null` opens on the list with
   *  nothing decoded, for a file of many fields. Resolves to what the editor
   *  needs of it. */
  private serveGribPanel(
    document: FieldglassDocument,
    panel: vscode.WebviewPanel,
    handle: Handle,
    // `gone`: the panel's saved view named a message the file no longer
    // holds (#1065), so it opens asking for one, as a changed file does.
    // `opening`: the editor of a file of many fields, which draws `shown`,
    // its first, unless its page's saved view names another (#2293).
    opts: { shown: MessageListing | null; viewer?: boolean; seed?: object; gone?: boolean; opening?: boolean },
  ): ViewerField {
    // Its file, for the worker thread that draws it (#1060). The document's
    // own handle is registered already; a handle opened by a caller is not.
    this.offThread.register(handle, { bytes: document.bytes });
    const key = document.uri.toString();
    const docHandle = () => this._handlesByDoc.get(key);
    const viewer = opts.viewer === true;
    // The user's default colormap as the panel opens (#1062): a later
    // change of the setting recolors no map already drawn.
    const settingColormap = configuredColormap();
    // The messages the page's numbers refer to: the file as it was when the
    // page was written.
    let listed: MessageListing[] = listMessages(handle);
    // The editor's list is one row per group of messages (#2293), and its
    // sliders step through a group's. Read with the listing, from the same
    // file. `null` for a panel of its own, which has no list.
    let groups: MessageGroup[] | null = null;
    // Each message's level as its group words it, which the heading's line
    // and the pickers name it by (#2309), in a panel of its own too.
    let levels = new Map<number, string>();
    const regroup = (current: Handle, count: number): void => {
      const all = groupsOf(current, count);
      groups = viewer ? all : null;
      levels = groupLevelLabels(all);
    };
    regroup(handle, listed.length);
    // A message as the page names it: with its level in its group's words,
    // and as the reader shows it where it has no group, in hectopascals where
    // it is stated in pascals (#2309, #2328).
    const named = (m: MessageListing): MessageListing & Pick<PanelField, "levelLabel"> =>
      ({ ...shownLevel(m), levelLabel: levels.get(m.index) ?? null });
    // A message as a picker names it, its level worded as the list words it
    // (#2309): `1000 hPa`, not the pascals a GRIB2 isobaric surface is
    // stated in.
    const pickerLabel = (m: MessageListing): string =>
      gribFieldLabel({ ...m, level: levels.get(m.index) ?? m.displayLevel });
    // Set until the editor's first render: a file of many fields opens on
    // its first, and its page's saved view, after a window reload, names the
    // one it drew instead (#2293).
    let opening = opts.opening === true;
    // The message the panel draws. A file that changes under the panel can
    // hold it at another index, or not at all (#959), so this moves. While
    // none is chosen yet (`choosing`), the page is written from the first
    // message, under no message's heading.
    let shown = opts.shown ?? listed[0];
    // Set while the editor waits for a message to be picked from its list:
    // it opened on a file of many fields and draws none until one is (#1055).
    let choosing = opts.shown === null;
    // The message the page has on screen: the last one a render drew. A
    // pick from the editor's list moves `shown` as it is asked for, and
    // until its answer comes the page still shows this one, which Export
    // CSV and Open in New Panel act on. `null` while none is drawn.
    let drawnMessage: MessageListing | null = null;
    // The message the picture on screen is of: the one drawn last, or the
    // one shown while none has been drawn yet.
    const onScreen = (): MessageListing => drawnMessage ?? shown;
    // The panel's last picture, which a page loaded again asks for (#1065).
    const lastDrawn: LastDrawn = {};
    // The tab names the message and the file (#1038). The panel keeps the
    // name of the file it was opened on: it draws from that document.
    const source = sourceName(document.uri);
    // The header's format badge (#1057): the file's GRIB edition.
    const badge = handle.format() === "grib1" ? "GRIB1" : "GRIB2";
    const titleOf = (m: MessageListing): string => gribTabTitle(m, source);
    // The editor's tab is the file's, and names it whatever is drawn.
    const setTitle = (title: string): void => {
      if (!viewer && panel.title !== title) panel.title = title;
    };
    // Every message in the file is a candidate "field B" for a difference map
    // (#239) and a V component (#241); the pickers only appear when there are
    // at least two. Each carries its identity, so a page written again for a
    // changed file finds its Field B by it (#959).
    const fieldsOf = (messages: MessageListing[]): CompareFieldOption[] =>
      messages.map((m) => ({
        index: m.index,
        label: pickerLabel(m),
        key: messageKey(m),
        // The frame the message states, which the Vectors row's note follows
        // for the pair's u (#1048).
        ...(m.uvRelativeToGrid === true ? { uvRelativeToGrid: true } : {}),
      }));
    let compareFields: CompareFieldOption[] | undefined = fieldsOf(listed);
    // Set while the panel's message is not exactly once in its changed file:
    // the new file's messages, to pick one from (#959). Declared before the
    // first write, which reads it.
    let picking: CompareFieldOption[] | null = opts.gone ? compareFields : null;
    if (opts.gone) setTitle(composeTabTitle("pick a message", source));
    // A changed file is read through the gate slice panels use (#839). The
    // panel's message is looked for in the new file by its identity, which is
    // Rust's (`MessageInfo.fingerprint`): the parameter, level, reference time,
    // step or range, grid, and ensemble member or product (for GRIB1, the
    // center's PDS extension as written). Exactly one match is drawn under its
    // own heading. None, or more than one, is refused, and the new file's
    // messages are offered instead (`picking`); nothing is drawn until one is
    // picked.
    // Made before the first write, which numbers the page from it.
    const gate = new PanelHandleGate<Handle>(handle, this.leases);

    const write = () => {
      // The U and V components start on a u/v pair on this message's grid,
      // this message as the u where it is one (#1843, #1048), read from the
      // handle the page's numbers refer to. With none, U starts on this
      // message.
      const search = picking || !gate.handle ? undefined : defaultMessagePair(gate.handle, shown, listed);
      const pair = search?.pair;
      const startU = pair?.u ?? shown.index;
      panel.webview.html = renderImagePanelHtml(
        panel.webview,
        named(shown),
        describeProjection(shown),
        colormapRegistry(),
        combineOpRegistry(),
        undefined,
        compareFields?.map((f) => {
          const there = listed.find((m) => m.index === f.index);
          // A message on another grid, or the panel's own, cannot be V
          // (#1856). One the listing does not hold is left a candidate.
          const notV = f.index === shown.index || (!!there && !sameGrid(there, shown));
          return {
            ...f,
            ...(f.index === startU ? { pairsAsU: true } : {}),
            ...(f.index === pair?.v ? { pairsAsV: true } : {}),
            ...(notV ? { notV: true } : {}),
          };
        }),
        // Written while no message is chosen (an imported colormap rebuilds
        // every panel): the page opens on the picker, never on the old heading.
        // So is the editor's page of a file of many fields, until one is
        // picked from its list (#1055).
        picking ?? (choosing ? compareFields : undefined),
        source,
        gate.page,
        {
          // The file's messages beside the map, the one drawn marked, read
          // from the file the page's numbers refer to (#1055).
          inventory: viewer
            ? inventoryHtml(
              gribInventory(listed, groups),
              picking || choosing ? null : { kind: "message", index: shown.index },
            )
            : undefined,
          ...(viewer && groups ? { groups: pageGroups(groups) } : {}),
          ...(opening ? { opening: true } : {}),
          seed: opts.seed,
          source: { kind: "file", uri: document.uri.toString() },
          badge,
          ...(search?.capped ? { vectorPairCapped: true } : {}),
        },
      );
    };
    this.trackRenderPanel(panel, write, gate, "grib", document.uri);

    const post = (reply: PanelReply) => postReply(panel, reply);

    // The refusal while no message is chosen, or `null` when one is.
    const refuse = (ask: { seq?: number } = {}): GridErrorMessage | null => {
      if (!picking && !choosing) return null;
      // With no file to read, the old file's messages are not offered: the
      // panel says it has no file, as paint does (#1350, #1508). It offers
      // the new file's once one opens (#1448).
      if (!gate.handle) {
        setTitle(composeTabTitle(NOTHING_DRAWN_TAB, source));
        return {
          type: "gridError",
          ...ask,
          messageIndex: shown.index,
          error: FILE_UNREADABLE,
          handleGone: true,
        };
      }
      // The editor of a file of many fields has decoded nothing, and asks
      // for a pick from its list (#1055).
      if (!picking) {
        return {
          type: "gridError",
          ...ask,
          messageIndex: shown.index,
          error: PICK_FROM_LIST,
          pickMessages: compareFields,
          choose: true,
        };
      }
      return {
        type: "gridError",
        ...ask,
        messageIndex: shown.index,
        error: MESSAGE_GONE,
        pickMessages: picking,
      };
    };
    const adopt = (current: Handle, ask: { seq?: number } = {}): boolean => {
      const next = listMessages(current);
      // The same messages in the same places: the file is the one the page was
      // written from (an editor closed and opened again, say). The page's
      // numbers still mean what they did, so the request is served.
      const again = picking ? undefined : next.find((m) => m.index === shown.index);
      // Nothing picked yet, the editor's list is written again from the
      // changed file, still waiting for a pick (#1055).
      if (choosing && !(again && sameMessages(listed, next))) {
        listed = next;
        regroup(current, next.length);
        drawnMessage = null;
        shown = next[0] ?? shown;
        compareFields = fieldsOf(next);
        gate.rewrite(current);
        write();
        return false;
      }
      if (again && sameMessages(listed, next)) {
        listed = next;
        regroup(current, next.length);
        // The message drawn, read from the new listing.
        if (drawnMessage) drawnMessage = next.find((m) => m.index === drawnMessage!.index) ?? null;
        shown = again;
        gate.keep(current);
        return true;
      }
      listed = next;
      regroup(current, next.length);
      compareFields = fieldsOf(next);
      const wanted = messageKey(shown);
      const found = picking ? [] : next.filter((m) => messageKey(m) === wanted);
      if (found.length === 1) {
        shown = found[0];
        // The page is written again, and draws nothing until it asks.
        drawnMessage = null;
        setTitle(titleOf(shown));
        gate.rewrite(current);
        write();
        return false;
      }
      picking = compareFields;
      // Nothing on screen is a message of this file any longer.
      drawnMessage = null;
      // The editor's list is the new file's from now on: its page is written
      // again, waiting for a pick, and its ready is answered with the
      // refusal (#1055).
      if (viewer) {
        gate.rewrite(current);
        write();
        return false;
      }
      // A render still running for the old message would name it again.
      gate.supersede();
      // The tab no longer names the message either.
      setTitle(composeTabTitle("pick a message", source));
      gate.keep(current);
      const refused = refuse(ask);
      if (refused) post(refused);
      return false;
    };
    // The user picked one of the new file's messages. The index is the one the
    // refusal listed, in the file the gate holds: it has already checked that
    // the file has not changed again since, and the editor may have closed.
    // `null` when the page is written again for it, or no pick is awaited.
    // The editor picks from its list with a render request instead (moveTo).
    const pick = (index: unknown): GridErrorMessage | null => {
      const current = gate.handle;
      if (!picking) return null;
      // A pick with no file to read from is answered, not dropped: the page
      // waits on "Rendering…" for an answer (#1508). So is one of a message
      // the refusal did not list, with the list again.
      if (!current || !isNonNegativeInt(index) || index >= current.count()) return refuse();
      const m = current.messageListing(index);
      if (!messageIsRenderable(m)) {
        return {
          type: "gridError",
          messageIndex: index,
          error: unrenderableStatus(m),
          pickMessages: picking,
        };
      }
      shown = m;
      picking = null;
      // The page is written again for it, and draws nothing until it asks.
      drawnMessage = null;
      setTitle(titleOf(shown));
      gate.rewrite(current);
      write();
      return null;
    };

    // Where the last move to a message picked from the editor's list (or
    // restored from its saved view) found the panel, while the render it
    // asked for is on its way (#2143). The page keeps the picture before on a
    // cancel (#1060), and a later control change names no message, so the
    // panel goes back to it too, or that change would draw the message
    // canceled. Kept through a newer render that replaces the move's own,
    // which draws the message moved to. Let go once a render is answered,
    // drawn or not (a failure names the message asked for, #1388), and when
    // the page is written again or the file changes, which place the panel
    // themselves. Only the editor moves, and its tab names the file, so
    // there is no title to put back.
    let movedFrom: {
      shown: MessageListing;
      picking: CompareFieldOption[] | null;
      choosing: boolean;
    } | null = null;
    const forgetMove = gate.onSuperseded(() => {
      movedFrom = null;
    });
    // The editor draws a message picked from its list in place (#1055): the
    // page asks for it with a render request naming it, and is not written
    // again, which on a file of thousands of messages took seconds. A pick
    // made before the last one is answered is superseded by it, as any
    // render is. The index is the page's, in the file the gate holds. `null`
    // once the panel draws it; otherwise the answer that says why it can't.
    const moveTo = (index: unknown, ask: { seq?: number }): GridErrorMessage | null => {
      const current = gate.handle;
      if (!current) {
        setTitle(composeTabTitle(NOTHING_DRAWN_TAB, source));
        return { type: "gridError", ...ask, messageIndex: shown.index, error: FILE_UNREADABLE, handleGone: true };
      }
      if (!isNonNegativeInt(index) || index >= current.count()) {
        return { type: "gridError", ...ask, messageIndex: shown.index, error: `this file has no message ${String(index)}` };
      }
      const m = current.messageListing(index);
      if (!messageIsRenderable(m)) {
        return { type: "gridError", ...ask, messageIndex: index, error: unrenderableStatus(m) };
      }
      // A move made while another is still on its way goes back to where
      // the first started: the page still shows that one.
      movedFrom ??= { shown, picking, choosing };
      shown = m;
      picking = null;
      choosing = false;
      setTitle(titleOf(shown));
      return null;
    };
    // A cancel of the render a move asked for, or a later move refused once
    // it had replaced that render, puts the panel back where the move found
    // it (#2143): the page still shows that message. Nothing to do once the
    // render was answered.
    const undoMove = (): void => {
      if (!movedFrom) return;
      ({ shown, picking, choosing } = movedFrom);
      movedFrom = null;
    };
    // What the page was written with for its message, for the one it moved to.
    const pickedOf = (m: MessageListing, reader: Handle): PickedMessage => {
      const label = m.grid ? m.grid.label : null;
      const supports = m.supports ?? NO_SUPPORT;
      // The pair the arrows start on for this message (#1843, #1048).
      const search = defaultMessagePair(reader, m, listed);
      const pair = search.pair;
      // The frame the row's note speaks of is that pair's u's (#1048).
      const startU = listed.find((f) => f.index === (pair?.u ?? m.index)) ?? m;
      return {
        index: m.index,
        key: messageKey(m),
        subBase: composeSubBase(named(m), source),
        crumbBase: gribCrumbBase(named(m), source),
        gridTurned: m.gridTurned ?? null,
        uvRelativeToGrid: startU.uvRelativeToGrid === true,
        pairSearchCapped: search.capped,
        grid: {
          label,
          reprojectable: m.reprojectable,
          placed: offersOverlays(m.placement),
          supports,
          unavailable: unavailableControls(
            { reprojectable: m.reprojectable, placement: m.placement, label, supports },
            { arrows: listed.length >= 2, csv: true },
          ),
        },
        vPartner: pair?.v ?? null,
        uPartner: pair?.u ?? null,
        onGrid: listed.filter((f) => sameGrid(f, m)).map((f) => f.index),
        vOffered: listed.some((f) => f.index !== m.index && sameGrid(f, m)),
      };
    };

    const paint = async (
      options: RenderOptions,
      rider: GribCompare | CrossCompare | string | undefined,
      ask: { seq?: number },
      signal: AbortSignal,
      withPick = false,
    ): Promise<GridReadyMessage | GridErrorMessage> => {
      const reader = gate.handle;
      // A difference with another map that can't be drawn says why (#1070).
      const compare = typeof rider === "string" ? undefined : rider;
      // The message asked for: `shown` can move while the render runs.
      const drawn = shown;
      // On the editor's page every answer names the message it draws, not
      // only a pick's own: a render asked after a pick, or by the page
      // loaded again when its tab is shown, draws the message picked, and
      // the page must label and mark that one (#1055). Read now, before the
      // render: `listed` can move with the file.
      const picked = withPick && reader ? { picked: pickedOf(drawn, reader) } : {};
      if (!reader) {
        // The page heads itself "Nothing drawn" on this answer (#1350), and
        // the tab says the same rather than name the message (#1388).
        movedFrom = null;
        setTitle(composeTabTitle(NOTHING_DRAWN_TAB, source));
        return {
          type: "gridError",
          messageIndex: drawn.index,
          error: FILE_UNREADABLE,
          ...ask,
          handleGone: true,
        };
      }
      // A message whose cells as stored are no picture of it is drawn on a
      // map (#2083), and the answer says so, so the picker follows. A
      // difference or a direction the user chose no colors for is drawn in
      // its own (#1972), and the answer's options name them.
      let drawnWith = onAMapWhereNeeded(options, drawn.supports, drawn.reprojectable);
      try {
        if (typeof rider === "string") throw new Error(rider);
        const palette = paletteDefaultOf(loadNative(), gribPaletteSubject(drawn, compare));
        const paletteNote = paletteNoteFor(drawnWith, palette);
        drawnWith = withSettingColormap(withPaletteDefault(drawnWith, palette), settingColormap);
        // A difference map combines this message (A) with the chosen message
        // (B); otherwise a plain single-field render. Both return the same
        // paint-ready RGBA, so the panel displays them identically.
        const rendered = await this.renderOnce(lastDrawn, reader, messageTarget(drawn.index, compare), drawnWith, signal);
        // The panel may have closed meanwhile, and its title is then gone.
        signal.throwIfAborted();
        // Named again once the file can be read (#1388).
        const title = titleOf(drawn);
        setTitle(title);
        drawnMessage = drawn;
        movedFrom = null;
        return {
          ...buildGridReadyMessage(rendered, named(drawn), drawnWith, { kind: "message", name: source }),
          ...(compare && !combinedInUnitsOfA(
            compare.op,
            drawn.units,
            isCross(compare) ? compare.unitsB : listed.find((m) => m.index === compare.messageIndexB)?.units ?? null,
          )
            ? { summaryUnits: "" }
            : {}),
          paletteNote,
          ...ask,
          ...picked,
          // The rider this map combined with, which the probe, the contours
          // and the CSV export follow until the next map lands (#1145).
          compare: echoOf(compare),
        };
      } catch (err) {
        unlessSuperseded(err);
        if (isCanceled(err)) {
          // The page keeps the picture before, and the panel its message.
          undoMove();
          return canceledRender(drawn.index, ask);
        }
        // The message is named even when it fails to draw (#1388): a first
        // paint after the file is read again can fail, and the tab and the
        // heading said "nothing drawn" while the file could not be read.
        movedFrom = null;
        const title = titleOf(drawn);
        setTitle(title);
        return {
          type: "gridError",
          messageIndex: drawn.index,
          error: `render failed: ${errorText(err)}`,
          ...ask,
          ...picked,
          titleLine: composeTitleLine(named(drawn), "message"),
          ...rangeRefusalOf(err),
        };
      }
    };

    // The arrows of a u/v pair, projected onto the current raster (#241). The
    // panel's own message is the u component; the picker chooses v. A refusal
    // travels with the reply — a grid with no forward geolocation cannot place
    // an arrow, and a v whose cells do not line up with u's is refused as a
    // combine would be (#793) — so the panel can say why rather than drawing
    // nothing.
    //
    // The pair is the page's (#1048): any two messages, drawn over the map of
    // whichever message it colors. Rust refuses a u on another grid than the
    // map's in the same words (`over`). Field A is the map's grid on a
    // difference map; B is on it too, or the map would have been refused.
    const projectVectors = async (reader: Handle, req: VectorRequest, signal: AbortSignal): Promise<VectorResultReply> => {
      // The message on screen: a pick still on its way is not drawn (#1065).
      const messageIndex = onScreen().index;
      if (!isNonNegativeInt(req.messageIndexV)) {
        return { type: "vectorResult", seq: req.seq, messageIndex, error: "no V component is chosen" };
      }
      // A page from before #1048 names no u: the map's own, as it was then.
      const u = req.messageIndexU === undefined ? messageIndex : req.messageIndexU;
      if (!isNonNegativeInt(u)) {
        return { type: "vectorResult", seq: req.seq, messageIndex, error: "no U component is chosen" };
      }
      const v = req.messageIndexV;
      // Whether the two are a u/v pair is Rust's answer (#1049); the names
      // are what the note says it about.
      const listing = (i: number) => reader.messageListing(i);
      return projectPair(this.offThread, reader, req, signal, {
        messageIndex,
        pair: [u, v],
        fields: { u, v, over: messageIndex },
        map: messageIndex,
        names: () => [u, v].map((i) => {
          const m = listing(i);
          return m.abbreviation ?? m.parameter ?? `#${i}`;
        }) as [string, string],
        units: () => [listing(u).units, listing(v).units],
      });
    };

    // Respond for the panel's lifetime: webview is created with
    // retainContextWhenHidden=false so VS Code tears down the DOM/JS
    // context when the tab is hidden; each remount posts a fresh `ready`
    // carrying the webview's (state-restored) selections, so the repaint
    // shows what the user had rather than the defaults.
    const sub = this.servePanel(panel, gate, {
      current: docHandle,
      adopt: (current, req) => adopt(current, answeredSeq(req)),
      // No message is chosen: a render is answered with the refusal again (a
      // page shown again after it was hidden asks for one).
      // The editor's page names the message picked from its list (#1055).
      render: async (req, signal) => {
        // The editor of a file of many fields opened on its first, and its
        // page's saved view names the message it drew before a window reload
        // (#2293): that one is drawn instead, found by its identity, as a
        // page waiting for a pick finds it below. Only for the first render.
        // A view whose message the file no longer holds draws no other in
        // its place: the editor asks for a pick, as it would have opened on
        // its list before (#1065).
        if (viewer && opening && req.type === "ready" && !picking && !choosing && gate.handle) {
          const again = restoredMessage(listed, req.restoring);
          if (again !== undefined && again !== shown.index) {
            // Moved from nothing drawn: a cancel of its draw leaves the
            // editor asking for a pick, as a view restored on its list did
            // (#2143), rather than on a first field it never drew.
            choosing = true;
            if (moveTo(again, seqOf(req)) !== null) choosing = false;
          } else if (again === undefined && readSelection(req.restoring)?.kind === "message") {
            choosing = true;
            setTitle(composeTabTitle("pick a message", source));
          }
        }
        opening = false;
        const moving = viewer && req.type === "rerenderRequest" && req.message !== undefined;
        const refused = moving ? moveTo(req.message, seqOf(req)) : null;
        if (refused) {
          // This request replaced the render of a move still on its way,
          // which is never drawn now: the page shows the message before it.
          undoMove();
          return refused;
        }
        // The editor opened on its list, as after a window reload, and its
        // page's saved view names the message it drew (#1065): that one is
        // drawn again if the file holds it, found by its identity. If not,
        // or it can't be drawn, the editor waits for a pick, as it opened.
        if (viewer && req.type === "ready" && choosing && !picking && gate.handle) {
          const again = restoredMessage(listed, req.restoring);
          if (again !== undefined && moveTo(again, seqOf(req)) === null) {
            return paint(resolveRerenderOptions(req), this.riderOf(panel, req, resolveGribCompare, true), seqOf(req), signal, viewer);
          }
        }
        return refuse(seqOf(req)) ??
          paint(resolveRerenderOptions(req), this.riderOf(panel, req, resolveGribCompare, true), seqOf(req), signal, viewer);
      },
      // Every other request would read a message nobody chose.
      withheld: () => (picking ? MESSAGE_GONE : choosing ? PICK_FROM_LIST : null),
      // A difference map's contours, probe and zonal mean are the combined
      // field's, not field A's (#329, #1208).
      // Of the message on screen, not one picked and still on its way
      // (#1065): the probe, contours and zonal mean are of the picture.
      field: (req) => {
        const m = onScreen();
        const rider = this.riderOf(panel, req, resolveGribCompare);
        const compare = typeof rider === "string" ? undefined : rider;
        return {
          index: m.index,
          field: m.index,
          target: messageTarget(m.index, compare),
          palette: gribPaletteSubject(m, compare),
          ...(typeof rider === "string" ? { refused: rider } : {}),
        };
      },
      // The message on screen, which another map compares with (#1070).
      drawn: () => (drawnMessage
        ? { field: drawnMessage.index, label: pickerLabel(drawnMessage), units: drawnMessage.units ?? null }
        : null),
      mapName: () => source,
      target: (req) => (req.message !== undefined ? req.message : shown.index),
      vectors: projectVectors,
      pick: (req) => pick(req.messageIndex),
      // Export CSV beside Export PNG (#1039): the message the panel draws,
      // which until then only the message table could export. Nothing while
      // no message is chosen.
      exportCsv: (req) => {
        if (picking || choosing || !drawnMessage || req.type !== "exportCsv") return;

        // From the message's own file, which the panel holds (#1338). The
        // message on screen, not one picked from the list and not yet drawn.
        this._csvExport = this.handleExportCsv(document, drawnMessage.index, req.fieldA === true, () => gate.handle);
      },
      exportPng: { dir: vscode.Uri.joinPath(document.uri, ".."), document: document.uri },
    });
    panel.onDidDispose(() => {
      sub.dispose();
      forgetMove.dispose();
      gate.dispose();
    });
    const field: ViewerField = {
      page: () => gate.page,
      // The message drawn, from the file the page holds, in a panel of its
      // own. Nothing while none is drawn: the button is not offered then.
      openInNewPanel: (seed) => {
        const reader = gate.handle;
        if (picking || choosing || !reader || !drawnMessage) return;
        this.openRenderPanel(document, drawnMessage, reader, seed);
      },
      chooseGridFile: () => void this.chooseGridFiles(document),
    };
    if (viewer) this.answerOpenInNewPanel(panel, field);
    return field;
  }

  /** Answer the "Open in New Panel" of `panel`, a page with a list of its
   *  source's contents (#1055), and a list row's Choose Grid File… (#2389),
   *  for the panel's life. A message from a page
   *  written over since is dropped: its numbers are the old page's. */
  private answerOpenInNewPanel(panel: vscode.WebviewPanel, field: ViewerField): void {
    const sub = panel.webview.onDidReceiveMessage((msg: WebviewMessage) => {
      if (!msg || msg.page !== field.page()) return;
      if (msg.type === "openInNewPanel") field.openInNewPanel(seedOf(msg.seed), msg.variableIndex);
      else if (msg.type === "chooseGridFile") field.chooseGridFile?.();
    });
    panel.onDidDispose(() => sub.dispose());
  }

  /** Public for tests; webview message handler also calls into this.
   *
   *  Dormant: `editable` is false, so no page sends the edit. If it is ever
   *  re-enabled, this path and {@link reparseAndCache} must call
   *  {@link PanelHandleGate.outdate} for every render panel on the document,
   *  as {@link reloadDocument} does. A render panel draws from the handle its
   *  gate holds, not the document's, so without it an edit whose reparse fails
   *  leaves the document with no handle and the panel serving the unedited
   *  file's pixels (#1338, #1369). */
  public applyP1Edit(
    document: FieldglassDocument,
    messageIndex: number,
    value: number
  ): void {
    const native = loadNative();
    if (!native) {
      throw new Error(
        `Fieldglass: native module ${nativeBinaryName()} could not be loaded`
      );
    }

    const oldBytes = document.bytes;
    // Try the cached handle first; fall back to a transient handle so
    // callers that haven't been through `resolveCustomEditor` (e.g.
    // unit tests that drive `applyP1Edit` directly off
    // `openCustomDocument`) still work.
    let handle = this._handlesByDoc.get(document.uri.toString());
    if (!handle) {
      try {
        handle = native.open(document.bytes);
      } catch (err) {
        console.error("[Fieldglass] setP1 lazy handle init failed:", err);
        vscode.window.showErrorMessage(`Fieldglass: failed to parse GRIB1: ${errorText(err)}`);
        return;
      }
    }
    // Held while it is read, so a transient handle is closed after (#1204).
    const lease = {};
    this.leases.hold(handle, lease);
    let newBytes: Uint8Array;
    try {
      if (handle.format() !== "grib1") {
        vscode.window.showErrorMessage(
          "Fieldglass: setP1 only applies to GRIB1 documents",
        );
        return;
      }
      try {
        newBytes = handle.setP1(messageIndex, value);
      } catch (err) {
        console.error("[Fieldglass] setP1 failed:", err);
        vscode.window.showErrorMessage(`Fieldglass: failed to set p1: ${errorText(err)}`);
        // Re-broadcast the old state so the input snaps back.
        this.broadcastUpdate(document);
        return;
      }
    } finally {
      this.leases.release(handle, lease);
    }

    document.setBytes(newBytes);
    // Bytes changed → the cached handle is stale. Drop it so the next
    // `openOrReuseHandle` reparses against the new bytes.
    this._handlesByDoc.delete(document.uri.toString());
    this.broadcastUpdate(document);

    this._onDidChangeCustomDocument.fire({
      document,
      label: `Edit forecast period (message ${messageIndex})`,
      undo: () => {
        document.setBytes(oldBytes);
        this.broadcastUpdate(document);
      },
      redo: () => {
        document.setBytes(newBytes);
        this.broadcastUpdate(document);
      },
    });
  }

  // -------------------------------------------------------------------------
  // Panel tracking
  // -------------------------------------------------------------------------

  private trackPanel(document: FieldglassDocument, panel: vscode.WebviewPanel): void {
    const key = document.uri.toString();
    this._editorDocs.set(key, document);
    let set = this._panelsByDoc.get(key);
    if (!set) {
      set = new Set();
      this._panelsByDoc.set(key, set);
    }
    set.add(panel);
    panel.onDidDispose(() => {
      const s = this._panelsByDoc.get(key);
      if (s) {
        s.delete(panel);
        if (s.size === 0) {
          // Last panel for this document closed — drop the reader handle
          // so we don't leak the parsed bytes + per-message decode cache
          // for every file the user has ever opened in this session. It is
          // closed now, or with the last render panel still on it (#1204),
          // which goes on drawing from it (#1338). The handle will be
          // rebuilt on the next `resolveCustomEditor`.
          this._panelsByDoc.delete(key);
          this._editorDocs.delete(key);
          this._handlesByDoc.delete(key);
          this._netcdfHandlesByDoc.delete(key);
          this._zipRefusals.delete(key);
          this._gridsByDoc.delete(key);
        }
      }
    });
  }

  /** Re-parse the document and push fresh messages to every panel
   *  bound to it. Rebuilds the cached handle exactly once per broadcast
   *  — earlier shape was O(panels) reparses on every edit. */
  private broadcastUpdate(document: FieldglassDocument): void {
    const panels = this._panelsByDoc.get(document.uri.toString());
    if (!panels || panels.size === 0) return;
    const messages = this.reparseAndCache(document);
    if (!messages) return;
    for (const p of panels) {
      p.webview.postMessage({ type: "update", messages, page: this._editorPages.get(p) });
    }
  }

  /** The document's bytes were read from disk again (File: Revert File,
   *  #1217). Every handle read from the old bytes is dropped, and every editor
   *  page on the document is written again from the new bytes, which opens
   *  the new handles: a GRIB file's messages, or a NetCDF file's dump and
   *  variables. Every render panel on the document is written again too, so it
   *  asks at once, and its {@link PanelHandleGate} finds the new handle and
   *  looks for its message or variable in the new file. An old handle is
   *  closed once every render panel on it has moved to the new one (#1204),
   *  and is never drawn from again: when the new bytes do not open, the
   *  panel says it has no file (#1338). */
  private reloadDocument(document: FieldglassDocument): void {
    const key = document.uri.toString();
    this._reverts.set(key, (this._reverts.get(key) ?? 0) + 1);
    this._handlesByDoc.delete(key);
    // A file read from disk again is looked at afresh: its grids may differ.
    this._gridsByDoc.delete(key);
    this._netcdfHandlesByDoc.delete(key);
    this._zipRefusals.delete(key);
    // The render panels drawing the old file, before an editor's metadata
    // page becomes the map of the new one (#1055): that map is drawn from
    // the new file already.
    const drawing = [...this._renderPanelDocs].filter(([, doc]) => doc === key).map(([panel]) => panel);
    for (const panel of this._panelsByDoc.get(key) ?? []) this.writeEditorPage(document, panel);
    for (const panel of drawing) {
      // The panel's handle is the old file's. If the new bytes did not open,
      // the panel has nothing to draw, not the old file (#1338).
      this._renderPanelGates.get(panel)?.outdate();
      this._renderPanelBuilders.get(panel)?.();
    }
  }

  /** An editor opened on `document`, whose bytes were read from disk as they
   *  are now. Each render panel on it is told what that file is. Whether the
   *  file opened is read per kind of panel: a GRIB panel needs a GRIB handle,
   *  a slice panel a NetCDF one. Both kinds are covered; a Zarr panel has no
   *  document.
   *
   *  - Opened, and the panel holds no handle: a file that could not be read
   *    left it empty (it says "Nothing drawn"), and it learns of the new
   *    handle only by asking. Its page is written again so that it asks now,
   *    as {@link reloadDocument} does for a revert (#1448).
   *  - Not opened, and the panel holds a handle: the file was replaced by
   *    bytes the panel cannot read. The handle it holds is the old file's,
   *    kept for an editor that merely closed (#1338), and is not drawn from
   *    as this file's. The gate is outdated and the page written again, so
   *    the panel says at once that the file can no longer be read and drops
   *    the old picture (#1508), as a revert does.
   *  - Opened, and the panel holds a handle: it is drawing, and moves to the
   *    document's new handle on its next request (#1204). It is left as it is.
   *  - Neither: it would say the same again. */
  private redrawRenderPanelsOnOpen(document: FieldglassDocument): void {
    const key = document.uri.toString();
    for (const [panel, doc] of this._renderPanelDocs) {
      if (doc !== key) continue;
      const gate = this._renderPanelGates.get(panel);
      const holds = gate?.handle !== undefined;
      const handles = this._renderPanelKinds.get(panel) === "grib" ? this._handlesByDoc : this._netcdfHandlesByDoc;
      if (holds === handles.has(key)) continue;
      if (holds) gate?.outdate();
      this._renderPanelBuilders.get(panel)?.();
    }
  }

  /** Send the current document state to a single panel (used by the
   *  `ready` mount handshake). Only a GRIB document has messages to send, and
   *  only from the handle its page was written from: the page's numbers are
   *  that file's. */
  private postCurrentMessages(
    panel: vscode.WebviewPanel,
    document: FieldglassDocument,
    page: unknown,
  ): void {
    const cached = this._handlesByDoc.get(document.uri.toString());
    if (!cached) return;
    panel.webview.postMessage({ type: "update", messages: listMessages(cached), page });
  }

  /** Open the document's bytes again as GRIB, for the edit path's `update`.
   *  Bytes that are not GRIB get no GRIB handle (#1217): a NetCDF document's
   *  handle lives in `_netcdfHandlesByDoc`. Only the edit path calls this, and
   *  it does not outdate the render panels' gates: see {@link applyP1Edit}. */
  private reparseAndCache(document: FieldglassDocument): MessageListing[] | undefined {
    const native = loadNative();
    if (!native) return undefined;
    const format = native.detectBytes(document.bytes);
    if (format !== "grib1" && format !== "grib2") {
      this._handlesByDoc.delete(document.uri.toString());
      return undefined;
    }
    try {
      const handle = this.prepareGridFiles(document, native.open(document.bytes));
      this.offThread.register(handle, { bytes: document.bytes });
      this._handlesByDoc.set(document.uri.toString(), handle);
      return listMessages(handle);
    } catch (err) {
      vscode.window.showErrorMessage(`Fieldglass: failed to re-parse after edit: ${errorText(err)}`);
      return undefined;
    }
  }

  /**
   * Get-or-build the cached reader handle for a document. Called from
   * the main `resolveCustomEditor` path; subsequent renders reuse the
   * cached handle to avoid re-parsing the entire file on every call.
   */
  private openOrReuseHandle(
    document: FieldglassDocument,
    format: string,
  ): Handle | undefined {
    const key = document.uri.toString();
    const cached = this._handlesByDoc.get(key);
    if (cached) return cached;
    const native = loadNative();
    if (!native) return undefined;
    try {
      const handle: Handle | undefined =
        format === "grib1" || format === "grib2"
          ? this.prepareGridFiles(document, native.open(document.bytes))
          : undefined;
      // Dropped, and closed, with the document's last panel (`trackPanel`).
      if (handle) {
        this.offThread.register(handle, { bytes: document.bytes });
        this._handlesByDoc.set(key, handle);
      }
      return handle;
    } catch (err) {
      void reportProblem(
        "error",
        couldNotOpen("GRIB file", sourceName(document.uri), document.uri.fsPath, err),
      );
      return undefined;
    }
  }

  /** Get-or-build the cached reader handle of a document drawn by variables:
   *  a NetCDF or HDF5 file, or a GeoTIFF (#1980). */
  private openOrReuseNetcdfHandle(
    document: FieldglassDocument,
  ): Handle | undefined {
    const key = document.uri.toString();
    const cached = this._netcdfHandlesByDoc.get(key);
    if (cached) return cached;
    const native = loadNative();
    if (!native) return undefined;
    try {
      const handle = native.open(document.bytes);
      this.offThread.register(handle, { bytes: document.bytes });
      this._netcdfHandlesByDoc.set(key, handle);
      this._zipRefusals.delete(key);
      return handle;
    } catch (err) {
      const format = native.detectBytes(document.bytes);
      if (format === "zarr") {
        this._zipRefusals.set(key, errorText(err));
        return undefined;
      }
      // The NetCDF reader opens HDF5 files too, and either may be the one.
      const what = sliceFile(format)?.opening ?? "file";
      void reportProblem("error", couldNotOpen(what, sourceName(document.uri), document.uri.fsPath, err));
      return undefined;
    }
  }

  /**
   * Pop a render tab for one NetCDF variable. Mirrors {@link openRenderPanel}
   * but drives the two-tier slice picker: every paint renders the chosen 2-D
   * plane via `handle.renderGrid(slice, …)`, and the picker (variable / axis / index
   * controls) flows its {@link SliceSpec} back on each `rerenderRequest`.
   */
  /** Open the slice panel for a NetCDF document, or a GeoTIFF (#1980), whose
   *  images are variables on `band`, `y` and `x`: a render panel of its own,
   *  or, with `into`, the editor's own page (#1055), which lists the file's
   *  contents beside the map and opens on `variableIndex`, or on the list
   *  with nothing decoded when that is `null`. */
  private openNetcdfRenderPanel(
    document: FieldglassDocument,
    variableIndex: number | null,
    seed?: object,
    into?: vscode.WebviewPanel,
    // The editor of a file with nothing to draw (#2293).
    nothing = false,
    // The editor of a file of many variables, which draws its first unless
    // its saved view names another (#2293).
    opening = false,
  ): ViewerField | undefined {
    const handle = this.openOrReuseNetcdfHandle(document);
    if (!handle) return undefined;
    return this.openSliceRenderPanel(
      {
        // Re-fetched rather than captured: a revert or a reopen gives the
        // document a new handle, which the panel's gate moves to. The panel
        // draws from the handle its gate holds, which stays open after the
        // document's editor closes (#1338).
        handle: () => this._netcdfHandlesByDoc.get(document.uri.toString()),
        exportDir: vscode.Uri.joinPath(document.uri, ".."),
        container: sliceFileOf(handle).container,
        noun: "file",
        source: sourceName(document.uri),
        document: document.uri,
        openBeside: into ? (v, s) => this.openNetcdfRenderPanel(document, v, s) : undefined,
        origin: { kind: "file", uri: document.uri.toString() },
      },
      handle,
      variableIndex,
      { panel: into, viewer: into !== undefined, seed, nothing, opening },
    )?.field;
  }

  /** Open the slice panel for a Zarr store directory (#659).
   *
   * A store has no `FieldglassDocument` — a custom editor cannot bind to a
   * directory, which is why this arrives from a command instead — so the subject
   * is keyed by the store's path. */
  public openZarrRenderPanel(
    storeUri: vscode.Uri,
    variableIndex: number | null,
    // The store's own page (#1055): its contents beside the map, as a file's
    // editor has. A store has no editor of its own, so this is the panel the
    // command opens. `seed`: the view a panel opened from it starts from.
    // `panel`: one VS Code opened again after a window reload, which the
    // page is written into (#1065). `lost`: the variable its saved view
    // named, which the store no longer holds, and `why`, when it holds it
    // but not the steps the view held.
    // `opening`: the store's page, opened on the first of many variables,
    // which its saved view replaces (#2293).
    // `nothing`: a store with nothing to draw, whose page says so (#2293).
    opts: {
      viewer?: boolean;
      seed?: object;
      panel?: vscode.WebviewPanel;
      lost?: string;
      why?: string;
      opening?: boolean;
      nothing?: boolean;
    } = {},
  ): void {
    const key = storeUri.toString();
    const handle = this._zarrHandlesByStore.get(key);
    if (!handle) return;
    // Dropped when no panel comes of this and none is open on the store, so
    // the map does not keep it for good.
    const unused = () => {
      if (!this._panelsByStore.has(key)) this._zarrHandlesByStore.delete(key);
    };
    let panel: vscode.WebviewPanel | undefined;
    try {
      const viewer = opts.viewer === true;
      panel = this.openSliceRenderPanel(
        {
          handle: () => this._zarrHandlesByStore.get(key),
          // Inside the store, not beside it: a store *is* a directory, so its own
          // folder is where a user expects an export to land.
          exportDir: storeUri,
          container: "Zarr",
          noun: "store",
          source: sourceName(storeUri),
          openBeside: viewer ? (v, s) => this.openZarrRenderPanel(storeUri, v, { seed: s }) : undefined,
          origin: { kind: "store", uri: storeUri.toString() },
        },
        handle,
        variableIndex,
        {
          // The store's page opens in the active group, as an editor does.
          column: viewer ? vscode.ViewColumn.Active : undefined,
          viewer,
          seed: opts.seed,
          panel: opts.panel,
          lost: opts.lost,
          why: opts.why,
          opening: opts.opening,
          nothing: opts.nothing,
        },
      )?.panel;
    } catch (err) {
      unused();
      throw err;
    }
    if (!panel) {
      unused();
      return;
    }
    // The store's handle goes with its last panel (#1204): a store has no
    // editor to keep it, and is opened again from the command.
    let panels = this._panelsByStore.get(key);
    if (!panels) this._panelsByStore.set(key, (panels = new Set()));
    panels.add(panel);
    panel.onDidDispose(() => {
      panels.delete(panel);
      if (panels.size > 0 || this._panelsByStore.get(key) !== panels) return;
      this._panelsByStore.delete(key);
      this._zarrHandlesByStore.delete(key);
    });
  }

  /** The slice panel, over whichever container answered.
   *
   * Both handles satisfy `Handle` with identical signatures, so nothing
   * below this line knows which one it has (#659). What differs is in the
   * `subject`: how to re-fetch the handle, where an export starts, and the
   * container's name.
   */
  private openSliceRenderPanel(
    subject: SlicePanelSubject,
    handle: Handle,
    // `null`: the editor of a file of many variables, which opens on its list
    // with nothing decoded until one is picked (#1055).
    variableIndex: number | null,
    // `panel`: the editor's own, which draws beside the file's contents
    // (`viewer`). `seed`: the view to start from (#1055).
    // `lost`: the variable a saved view named, which the file no longer
    // holds (#1065); the panel opens asking for a pick, as for a changed
    // file. `why`: what is gone, when the variable is there but the steps
    // the view held are not.
    opts: {
      panel?: vscode.WebviewPanel;
      column?: vscode.ViewColumn;
      viewer?: boolean;
      seed?: object;
      lost?: string;
      why?: string;
      nothing?: boolean;
      opening?: boolean;
    } = {},
  ): { panel: vscode.WebviewPanel; field: ViewerField } | undefined {
    let variables = listVariablesOf(handle);
    // The user's default colormap as the panel opens (#1062), as a GRIB
    // panel's.
    const settingColormap = configuredColormap();
    // An unreadable variable is in the list, for the picker to show, but a
    // render never starts on one (#1136).
    const startOn =
      variables.find((v) => v.index === variableIndex && readable(v)) ?? variables.find(readable);
    // The editor of a file with nothing to draw (only coordinates, or only
    // variables this build can't read) is still the map page, with its list
    // saying why for each array and the Variable picker saying there is none
    // (#2293, the owner's judgement of #1055, #1058). It draws nothing, and
    // answers every request with why.
    let nothing = !startOn && opts.viewer === true && opts.nothing === true;
    // Set until the editor's first render: a file of many variables opens on
    // its first, and its page's saved view, after a window reload, names the
    // one it drew instead (#2293). A view the file no longer holds as saved
    // draws no other in its place: the editor asks for a pick (#1065).
    let opening = opts.viewer === true && opts.opening === true && !nothing;
    if (!startOn && !nothing) return undefined;
    let initialVar: VariableInfo = startOn ?? NO_VARIABLE;

    let initial = defaultSliceSpec(initialVar);
    // The slice's own answers — its family, and whether it can be reprojected —
    // asked of the placement the handle renders from (#574), once per variable
    // and axis pair. A slice the handle cannot place at all still opens, on the
    // source view alone. Keyed by handle as well, since a document reopened
    // under the panel brings a new one.
    const grids = new WeakMap<Handle, Map<string, SliceGrid | null>>();
    const gridOf = (h: Handle, spec: SliceSpec): SliceGrid | null => {
      let known = grids.get(h);
      if (!known) grids.set(h, (known = new Map()));
      const key = `${spec.variableIndex}:${spec.yDim}:${spec.xDim}`;
      if (!known.has(key)) {
        let grid: SliceGrid | null = null;
        try {
          grid = h.sliceGrid(axesOf(spec));
        } catch (err) {
          console.error("[Fieldglass] sliceGrid failed:", err);
        }
        known.set(key, grid);
      }
      return known.get(key) ?? null;
    };
    // The axis values the export name reads each held dimension's coordinate
    // from (#1112), per handle and asked for once: every animation frame
    // renders, and a coordinate array does not change under one handle.
    const axes = new WeakMap<Handle, Map<string, AxisValues | null>>();
    const axisOf = (h: Handle, variableIndex: number) => {
      let known = axes.get(h);
      if (!known) axes.set(h, (known = new Map()));
      const cache = known;
      const read = axisReader(h, variableIndex);
      return (dim: number): AxisValues | null => {
        const key = `${variableIndex}:${dim}`;
        if (!cache.has(key)) cache.set(key, read(dim));
        return cache.get(key) ?? null;
      };
    };
    // A file's own description of itself, for the editor's list: a NetCDF or
    // HDF5 file has one, a Zarr store (no document) does not (#1055), and
    // neither does a GeoTIFF, whose `metadata` refuses (#1980).
    const datasetOf = (h: Handle): DatasetMeta | undefined => {
      if (!subject.document) return undefined;
      try {
        if (h.format() !== "netcdf") return undefined;
        return h.metadata();
      } catch (err) {
        console.error("[Fieldglass] Handle.metadata failed:", err);
        return undefined;
      }
    };
    // Nothing is placed for a file with nothing to draw.
    const openedGrid = nothing ? null : gridOf(handle, initial);
    // What a rebuilt panel is written from. The slice drawn last rather than the
    // one the panel opened on: a rebuild restores the picker's saved selection,
    // and a map target the opening slice could not take would not survive it.
    let shown = { meta: sliceField(initialVar, openedGrid), grid: openedGrid };
    // The tab names the variable drawn and the file or store (#1038). It
    // follows the variable: set again by every render, from the variable the
    // render drew.
    const titleOf = (v: VariableInfo): string =>
      composeTabTitle(cleanTitlePart(v.name) || "variable", subject.source);
    const viewer = opts.viewer === true;
    const panel = opts.panel ?? vscode.window.createWebviewPanel(
      FieldglassEditorProvider.renderViewType,
      viewer ? cleanTitlePart(subject.source) || subject.container : titleOf(initialVar),
      { viewColumn: opts.column ?? vscode.ViewColumn.Beside, preserveFocus: false },
      { enableScripts: true, retainContextWhenHidden: false, localResourceRoots: [vscode.Uri.file(PAGE_SCRIPT_ROOT)] },
    );
    // The editor's tab is the file's, and names it whatever is drawn.
    const setTitle = (title: string): void => {
      if (!viewer && panel.title !== title) panel.title = title;
    };
    // A saved view whose variable is gone opens asking for one (#1065).
    if (opts.lost !== undefined) setTitle(composeTabTitle("pick a variable", subject.source));
    // The handle the page's list and numbers were read from.
    let listedFrom = handle;
    let slice: SlicePanelData = { variables, initial, ...(nothing ? {} : slicePairOf(handle, variables, initial)) };
    // Whether the page has a Vectors row (#1048): two variables or more to
    // pick a pair from. The "Not available" line names the arrows only then.
    const arrowsOffered = (): boolean => sliceVectorFields(slice).length >= 2;
    // The handle the page's variable list was read from. A changed file's
    // variables can be others, or the same ones numbered differently, so the
    // panel is written again from the new file, and the page restores its
    // selection by the variable's name (#839). Made before the first write,
    // which numbers the page from it.
    const gate = new PanelHandleGate<Handle>(handle, this.leases);
    // Said in place of drawing while the variable the page was showing is no
    // longer in the file, or the file has none left, and none has been picked
    // since. Kept until a pick, as a GRIB panel keeps `picking`: a page
    // written again (an imported color table) or shown again after it was
    // hidden asks with its `ready`, and is answered with this rather than
    // with the new file's first variable (#1237). Declared before the first
    // write, which reads it.
    let refusal: string | null = nothing
      ? NOTHING_DRAWABLE
      : variableIndex === null
      ? PICK_FROM_LIST
      : opts.lost !== undefined
        ? `${opts.why ?? `${opts.lost} is no longer in the ${subject.noun}`}, so nothing was drawn. Pick a variable to draw.`
        : null;
    // Set while the editor waits for its first variable to be picked from its
    // list (#1055): the refusal then asks for a pick, and is no failure.
    let choosing = variableIndex === null;
    // While a pick is awaited, the variable the panel last drew, by name. The
    // page's own slice is then the new file's first variable, which nobody
    // picked, so a further change to the file looks for this one instead, as
    // a GRIB panel goes on refusing until a pick (#1237).
    let lost: string | null = opts.lost ?? null;
    // The panel's last picture, which a page loaded again asks for (#1065).
    const lastDrawn: LastDrawn = {};
    // The slice the last render drew, and how a list names it, which another
    // map compares with (#1070). `null` while none is drawn.
    let drawnSlice: { field: SliceRequest; label: string; units: string | null } | null = null;
    const write = () => {
      panel.webview.html = renderImagePanelHtml(
        panel.webview,
        shown.meta,
        sliceCaption(subject.container, shown.grid),
        colormapRegistry(),
        combineOpRegistry(),
        // Until a variable is picked, the page is written with no variable's
        // heading: the variable it would otherwise name is one nobody picked
        // (#1230, #1237). A file with none to draw says so (#2293).
        refusal !== null ? { ...slice, picking: true, ...(nothing ? { nothing: true } : {}) } : slice,
        undefined,
        undefined,
        subject.source,
        gate.page,
        {
          // The file's contents beside the map, the variable drawn marked
          // (#1055). The page marks the one it draws from then on.
          inventory: viewer
            ? inventoryHtml(
              sliceInventory(listedFrom, variables, datasetOf(listedFrom), subject.container),
              refusal !== null ? null : { kind: "variable", index: shown.meta.index },
            )
            : undefined,
          ...(opening ? { opening: true } : {}),
          seed: opts.seed,
          source: subject.origin,
          badge: subject.container,
        },
      );
    };
    this.trackRenderPanel(panel, write, gate, "slice", subject.document);
    const post = (reply: PanelReply) => postReply(panel, reply);

    // `picked`: the request is a render, which a page waiting for a pick asks
    // for only once a variable is picked, so its slice names a choice.
    const adopt = (
      current: Handle,
      asked: SliceSpec | undefined,
      ask: { seq?: number } = {},
      picked = false,
    ): void => {
      const name = refusal !== null && lost !== null && !picked
        ? lost
        : (variables.find((v) => v.index === asked?.variableIndex) ?? initialVar).name;
      lost = null;
      const next = listVariablesOf(current);
      listedFrom = current;
      // Never one this build cannot read (#1136).
      const firstReadable = next.find(readable);
      // Nothing picked yet: the editor's list is written again from the
      // changed file, still waiting for a pick (#1055).
      if ((choosing || nothing) && !picked && firstReadable) {
        // A file that had nothing to draw now has: it opens on its first, as
        // the editor of any file does (#2293).
        if (nothing) {
          nothing = false;
          refusal = null;
        }
        variables = next;
        initialVar = firstReadable;
        initial = defaultSliceSpec(firstReadable);
        slice = { variables, initial, ...slicePairOf(current, variables, initial) };
        const grid = gridOf(current, initial);
        shown = { meta: sliceField(firstReadable, grid), grid };
        gate.rewrite(current);
        write();
        return;
      }
      const same = next.find((v) => v.name === name && readable(v));
      const opened = same ?? firstReadable;
      if (!opened) {
        // Nothing is left under the old heading or tab either: the page clears
        // its picture on this error, and a page written again names no
        // variable (#1237). The gate keeps the old handle, so the next request
        // looks at the file again, but nothing is drawn from it: should the
        // document be read again into bytes that do not open, the panel has
        // no file, not the old one (#1338).
        gate.outdate();
        // A render still running for the old variable would name it again.
        gate.supersede();
        refusal = `The ${subject.container} ${subject.noun} no longer has a variable to draw.`;
        lost = name;
        setTitle(composeTabTitle("pick a variable", subject.source));
        post({
          type: "gridError",
          messageIndex: asked?.variableIndex ?? initial.variableIndex,
          error: refusal,
          ...ask,
          sliceGrid: sliceAnswer(null),
          noVariables: true,
        });
        return;
      }
      variables = next;
      initialVar = opened;
      initial = defaultSliceSpec(opened);
      slice = { variables, initial, ...slicePairOf(current, variables, initial) };
      refusal = same
        ? null
        : name === ""
          ? `The view names no variable of this ${subject.noun}, so nothing was drawn. Pick a variable to draw.`
          : `${name} is no longer in the ${subject.noun}, so nothing was drawn. Pick a variable to draw.`;
      lost = same ? null : name;
      const grid = gridOf(current, initial);
      shown = { meta: sliceField(opened, grid), grid };
      // The tab names no variable either while one is to be picked, as a GRIB
      // panel's names no message (#1230). The render of the picked one
      // renames it.
      setTitle(same ? titleOf(opened) : composeTabTitle("pick a variable", subject.source));
      gate.rewrite(current);
      write();
    };

    // The variable a render is actually drawing. The picker can move off the
    // one the panel opened on, and the heading and probe units have to follow
    // it; labeling every render with `initialVar` reported the opening
    // variable's units against whatever was on screen.
    const renderedVar = (spec: SliceSpec): VariableInfo =>
      variables.find((v) => v.index === spec.variableIndex) ?? initialVar;

    const paint = async (
      requested: RenderOptions,
      spec: SliceSpec,
      rider: NetcdfCompare | CrossCompare | string | undefined,
      ask: { seq?: number },
      signal: AbortSignal,
    ): Promise<GridReadyMessage | GridErrorMessage> => {
      const reader = gate.handle;
      // A difference with another map that can't be drawn says why (#1070).
      const compare = typeof rider === "string" ? undefined : rider;
      // Field B when it is a slice of this file.
      const ownB = isCross(compare) ? undefined : compare;
      if (!reader) {
        // With no handle nothing is placed, so the picker and the Overlay row
        // stop offering what only a placed slice takes (#839). The page heads
        // itself "Nothing drawn" (#1350), and the tab says the same (#1388).
        setTitle(composeTabTitle(NOTHING_DRAWN_TAB, subject.source));
        return {
          type: "gridError",
          messageIndex: spec.variableIndex,
          error: FILE_UNREADABLE,
          ...ask,
          sliceGrid: sliceAnswer(null),
          handleGone: true,
        };
      }
      // The picker offers the map targets for the slice it last drew (#822). A
      // request for one that this slice cannot take — the picker has just moved
      // onto it — is drawn in the source view, and the answer goes back with
      // the render so the picker follows.
      const grid = gridOf(reader, spec);
      // And a slice whose cells as stored are no picture of it is drawn on a
      // map instead (#2083).
      let options: RenderOptions = onAMapWhereNeeded(
        grid?.reprojectable || requested.projection === "source"
          ? requested
          : { ...requested, projection: "source" },
        grid?.supports,
        grid?.reprojectable === true,
      );
      try {
        if (typeof rider === "string") throw new Error(rider);
        // A difference or a direction the user chose no colors for is drawn
        // in its own (#1972).
        const palette = paletteDefaultOf(loadNative(), slicePaletteSubject(renderedVar(spec), compare));
        const paletteNote = paletteNoteFor(options, palette);
        options = withSettingColormap(withPaletteDefault(options, palette), settingColormap);
        // A difference map combines this slice (A) with a second slice (B) —
        // the same or another variable at its own indices; otherwise a plain
        // single-slice render. Both return the same paint-ready RGBA.
        const rendered = await this.renderOnce(lastDrawn, reader, sliceTarget(spec, compare, variables), options, signal);
        // The panel may have closed meanwhile, and its title is then gone.
        signal.throwIfAborted();
        shown = { meta: sliceField(renderedVar(spec), grid), grid };
        // Every animation frame renders, and the tab is renamed only when the
        // variable changed.
        const title = titleOf(renderedVar(spec));
        setTitle(title);
        // The slice drawn, in the PNG name as in the subtitle (#1112).
        const held = heldSliceParts(
          renderedVar(spec).dims,
          spec,
          axisOf(reader, spec.variableIndex),
          memoAxisDecimals,
        );
        drawnSlice = {
          field: sliceOf(spec, variables),
          label: [renderedVar(spec).name, composeSliceNote(held ?? [], null)].filter((x) => !!x).join(" · "),
          units: renderedVar(spec).units ?? null,
        };
        return {
          ...ask,
          ...buildGridReadyMessage(
            rendered,
            sliceTitle(renderedVar(spec), spec.variableIndex, compare),
            options,
            { kind: "variable", name: subject.source },
            held ?? [],
          ),
          ...(compare && !combinedInUnitsOfA(
            compare.op,
            renderedVar(spec).units,
            isCross(compare) ? compare.unitsB : variables.find((v) => v.index === compare.variableIndexB)?.units ?? null,
          )
            ? { summaryUnits: "" }
            : {}),
          paletteNote,
          sliceGrid: sliceAnswer(grid, arrowsOffered()),
          // The slice drawn, which the subtitle names (#1041), and Field B's
          // indices when it is a difference of two slices of this variable.
          slice: spec,
          compareSliceIndicesB:
            ownB && ownB.variableIndexB === spec.variableIndex ? ownB.sliceIndicesB : null,
          // The rider this map combined with, as for a GRIB panel (#1145).
          compare: echoOf(compare),
        };
      } catch (err) {
        unlessSuperseded(err);
        if (isCanceled(err)) return canceledRender(spec.variableIndex, ask);
        // The panel is about the variable asked for, drawn or not (#1388): the
        // tab, the heading and a page written again name it, and the page
        // clears a picture of another variable. They named the variable drawn
        // before, which was no longer the one picked.
        shown = { meta: sliceField(renderedVar(spec), grid), grid };
        const title = titleOf(renderedVar(spec));
        setTitle(title);
        // The answers go with the error too. The picker has moved onto this
        // slice, and a failed render must not leave it, or the Overlay row, on
        // the previous slice's answer (#839).
        //
        // A variable with a dimension of length 0 has no cells, and Rust
        // refuses it naming the dimension (#1425). That is the file's shape,
        // not a failure, so the panel says it as a plain status, as it says
        // "no values" (#871). Read off the dimensions this panel holds and the
        // refusal's code, never its wording (#1155).
        const empty = errorCode(err) === "unsupported"
          ? [renderedVar(spec), ownB ? variables.find((v) => v.index === ownB.variableIndexB) : undefined]
            .flatMap((v) => v?.dims ?? [])
            .find((d) => d.length === 0)
          : undefined;
        const nothingToDraw = empty !== undefined;
        return {
          type: "gridError",
          messageIndex: spec.variableIndex,
          // Said of the dimension, in the words the reasons use (#2389).
          error: empty !== undefined
            ? `The "${empty.name}" dimension is empty, so there is nothing to draw.`
            : `render failed: ${errorText(err)}`,
          ...(nothingToDraw ? { nothingToDraw: true } : {}),
          ...ask,
          titleLine: composeTitleLine(sliceTitle(renderedVar(spec), spec.variableIndex), "variable"),
          sliceGrid: sliceAnswer(grid, arrowsOffered()),
          ...rangeRefusalOf(err),
        };
      }
    };

    // The slice a request names: the one the page drew, which it sends.
    const specOf = (req: { slice?: SliceSpec }): SliceSpec => req.slice ?? initial;

    // The line through the probed cell, along the axis the panel picked (#172).
    // A failure answers with no line rather than an error toast: the plot is
    // a companion to the readout, and a variable with no axis to read along is
    // an ordinary state, not something the user did wrong.
    const line = async (reader: Handle, req: LineRequest, signal: AbortSignal): Promise<LineResultReply> => {
      const spec = specOf(req);
      const none: LineResultReply = { type: "lineResult", seq: req.seq, messageIndex: spec.variableIndex, result: null };
      const indices = lineIndices(spec, req.gridI, req.gridJ);
      if (!indices || !isNonNegativeInt(req.alongDim)) return none;
      const a = lineOf(variables, spec.variableIndex, req.alongDim, indices);
      // On a difference map, the line through the combined field (#1208):
      // Field B's slice with the same cell written in. Along an axis of the
      // map the line is a row or column of it; along a held axis Field B stays
      // where it is drawn, as it does while Field A steps (the owner's
      // decision on #1208).
      // A difference with another map has no line yet: its two files are
      // read apart, and `decodeLineCombined` reads one (#1070).
      if (this.compareViews.rider(panel, req) !== undefined) return none;
      const compare = resolveNetcdfCompare(req);
      const indicesB = compare
        ? lineIndices({ ...spec, variableIndex: compare.variableIndexB, sliceIndices: compare.sliceIndicesB }, req.gridI, req.gridJ)
        : null;
      if (compare && !indicesB) return none;
      const heldB = req.alongDim !== spec.yDim && req.alongDim !== spec.xDim;
      try {
        const result = compare && indicesB
          ? await this.offThread.run(reader, "decodeLineCombined", [{
            a,
            // A held B is one cell, so every axis of it is named, the one A
            // reads along included (#1075).
            b: lineOf(variables, compare.variableIndexB, req.alongDim, indicesB, heldB),
            op: compare.op,
            readB: heldB ? "held" : "along",
          }], signal)
          : await this.offThread.run(reader, "decodeLine", [a], signal);
        return { ...none, result: lineShown(result) };
      } catch (err) {
        unlessSuperseded(err);
        // A cancel is not a cell with no line: the page says nothing of it
        // (#1060, #2131).
        return { ...none, ...canceledMark(err) };
      }
    };

    // The coordinate values a cross-section labels an axis from (#171). Like
    // the line above, a failure answers with no values rather than an error:
    // an axis with no coordinate array is an ordinary state, and the panel
    // falls back to drawing indices.
    //
    // With no handle the dispatch still answers, saying so (`handleGone`): the
    // document was read again into bytes that did not open (File: Revert File;
    // #839, #1338), and closing the editor does not do this. A panel holds a
    // cross-section's render for its Y axis (#1043), and the render is what
    // tells the user the file is gone.
    const axis = (reader: Handle, req: AxisRequest): AxisResultReply => {
      const spec = specOf(req);
      // The answer names the variable it is for, so a page that has moved to
      // another variable meanwhile files it under the right one (#1041).
      const none: AxisResultReply = { type: "axisResult", dim: req.dim, variableIndex: spec.variableIndex, result: null };
      if (!isNonNegativeInt(req.dim)) return none;
      try {
        return { ...none, result: axisShown(reader.axisValues(spec.variableIndex, req.dim)) };
      } catch {
        return none;
      }
    };

    // Arrows from two variables, each held at the slice the map draws (#1048):
    // on its two axes and, on every other, where the map is held, by name.
    // A variable that cannot be held there is refused, saying why; one that
    // can but is on another grid is refused by Rust as a combine is (`over`
    // is the map's slice, Field A's on a difference map).
    const sliceVectors = async (reader: Handle, req: VectorRequest, signal: AbortSignal): Promise<VectorResultReply> => {
      const spec = specOf(req);
      const messageIndex = spec.variableIndex;
      const refuse = (error: string): VectorResultReply => ({ type: "vectorResult", seq: req.seq, messageIndex, error });
      if (!isNonNegativeInt(req.messageIndexU)) return refuse("no U component is chosen");
      if (!isNonNegativeInt(req.messageIndexV)) return refuse("no V component is chosen");
      const pair: [number, number] = [req.messageIndexU, req.messageIndexV];
      const [u, v] = pair.map((i) => heldWith(variables, spec, i));
      if (typeof u === "string") return refuse(u);
      if (typeof v === "string") return refuse(v);
      const named = (i: number) => variables.find((x) => x.index === i);
      return projectPair(this.offThread, reader, req, signal, {
        messageIndex,
        pair,
        fields: { u, v, over: sliceOf(spec, variables) },
        names: () => pair.map((i) => named(i)?.name ?? `#${i}`) as [string, string],
        units: () => [named(pair[0])?.units ?? null, named(pair[1])?.units ?? null],
      });
    };

    const sub = this.servePanel(panel, gate, {
      current: () => subject.handle(),
      adopt: (current, req) => {
        adopt(current, "slice" in req ? req.slice : undefined, answeredSeq(req), req.type === "rerenderRequest");
        return false;
      },
      render: async (req, signal) => {
        const spec = specOf(req);
        // Nothing in the file can be drawn (#2293): every render is answered
        // with why, a plain status and not a failure.
        if (nothing) {
          const reader = gate.handle;
          return {
            type: "gridError",
            messageIndex: spec.variableIndex,
            error: reader ? NOTHING_DRAWABLE : FILE_UNREADABLE,
            ...seqOf(req),
            sliceGrid: sliceAnswer(null),
            ...(reader ? { choose: true as const } : { handleGone: true }),
          };
        }
        if (opening && req.type === "ready" && !choosing && lost === null && gate.handle &&
          readSelection(req.restoring)?.kind === "variable" && !restoredVariable(variables, spec, req.restoring)) {
          choosing = true;
          refusal = PICK_FROM_LIST;
        }
        opening = false;
        // The editor opened on its list, as after a window reload, and its
        // page found the variable its saved view names (#1065): it is drawn
        // again, on the slice the page restored. Only while the editor waits
        // for its first pick, not for one a changed file asked for.
        if (
          req.type === "ready" && choosing && lost === null && gate.handle &&
          restoredVariable(variables, spec, req.restoring)
        ) {
          refusal = null;
          choosing = false;
        }
        if (req.type === "ready" && refusal !== null) {
          // Read from the file the panel holds, which stays open after its
          // editor closes (#1338).
          const reader = gate.handle;
          return {
            type: "gridError",
            messageIndex: spec.variableIndex,
            error: reader ? refusal : FILE_UNREADABLE,
            ...seqOf(req),
            sliceGrid: sliceAnswer(reader ? gridOf(reader, spec) : null, arrowsOffered()),
            pickVariable: true,
            ...(reader ? {} : { handleGone: true }),
            ...(reader && choosing ? { choose: true as const } : {}),
          };
        }
        // The page asks for no render while it waits for a pick, so the next
        // one it asks for draws the variable picked (#1237).
        if (req.type === "rerenderRequest") {
          refusal = null;
          lost = null;
          choosing = false;
        }

        // `ready` carries the webview's (state-restored) selections and slice,
        // exactly like a rerenderRequest, so a remount repaints what the user
        // had; a fresh panel sends its defaults.
        return paint(resolveRerenderOptions(req), spec, this.riderOf(panel, req, resolveNetcdfCompare, true), seqOf(req), signal);
      },
      withheld: () => (nothing ? NOTHING_DRAWABLE : null),
      // A difference map's contours, probe and zonal mean are the combined
      // field's, not slice A's (#329, #1208).
      field: (req) => {
        const spec = specOf(req);
        const rider = this.riderOf(panel, req, resolveNetcdfCompare);
        const compare = typeof rider === "string" ? undefined : rider;
        return {
          index: spec.variableIndex,
          field: sliceOf(spec, variables),
          target: sliceTarget(spec, compare, variables),
          palette: slicePaletteSubject(renderedVar(spec), compare),
          ...(typeof rider === "string" ? { refused: rider } : {}),
        };
      },
      // The slice on screen, which another map compares with (#1070).
      drawn: () => drawnSlice,
      mapName: () => subject.source,
      target: (req) => req.slice?.variableIndex ?? initialVar.index,
      vectors: sliceVectors,
      line,
      axis,
      exportCsv: (req) => {
        const spec = req.slice;
        if (
          req.type !== "exportSliceCsv" ||
          !spec ||
          !isNonNegativeInt(spec.variableIndex) ||
          !isNonNegativeInt(spec.yDim) ||
          !isNonNegativeInt(spec.xDim) ||
          !Array.isArray(spec.sliceIndices) ||
          !spec.sliceIndices.every((n) => isNonNegativeInt(n))
        ) {
          return;
        }
        // From the slice's own file, which the panel holds (#1338).
        this._csvExport = this.handleExportSliceCsv(
          { ...subject, handle: () => gate.handle },
          spec,
          req.fieldA === true,
        );
      },
      exportPng: { dir: subject.exportDir, document: subject.document },
    });
    panel.onDidDispose(() => {
      sub.dispose();
      gate.dispose();
    });
    const field: ViewerField = {
      page: () => gate.page,
      // The variable the page names, which it draws, in a panel of its own
      // (#1055). Nothing while a pick is awaited, or for a variable the
      // file does not hold: the number is the page's, not the provider's.
      openInNewPanel: (seed, asked) => {
        if (refusal !== null || !gate.handle || !isNonNegativeInt(asked)) return;
        if (!variables.some((v) => v.index === asked)) return;
        subject.openBeside?.(asked, seed);
      },
    };
    if (opts.viewer) this.answerOpenInNewPanel(panel, field);
    return { panel, field };
  }

  /** Answer a render panel's page for the panel's life (#1808): every request
   *  the gate admits gets exactly one reply, posted here, and only `subject`
   *  differs between a GRIB panel and a slice panel. See `panel-protocol.ts`
   *  for the requests that are answered some other way. */
  private servePanel(
    panel: vscode.WebviewPanel,
    gate: PanelHandleGate<Handle>,
    subject: PanelSubject,
  ): vscode.Disposable {
    const post = (reply: PanelReply) => postReply(panel, reply);
    // The requests being answered off the host's thread (#1060), by kind: a
    // newer request of a kind supersedes the one before it, whose answer
    // nobody waits for any more (the page counts its latest by `seq`).
    const inFlight = new Map<string, AbortController>();
    const hidden = new HiddenPanelProgress(panel);
    const serve = (kind: string, answer: (signal: AbortSignal) => Promise<PanelReply>): AbortController => {
      inFlight.get(kind)?.abort(new CanceledError(true));
      const asked = new AbortController();
      inFlight.set(kind, asked);
      // The page this is for: a reply to a page written over meanwhile
      // would reach the new one, whose numbers are another file's (#1202).
      const page = gate.page;
      // The file the request reads stays open until it is answered, should
      // the panel move to another meanwhile (#1204).
      const reading = gate.handle;
      if (reading) this.leases.hold(reading, asked);
      hidden.start();
      void answer(asked.signal)
        .then((reply) => {
          if (closed || isSuperseded(asked.signal.reason) || gate.page !== page) return;
          post(reply);
          // A map drawing a difference with this one follows its field (#1070).
          if (reply.type === "gridReady") this.compareViews.drew(panel);
        }, (err: unknown) => {
          if (isSuperseded(err)) return;
          console.error("[Fieldglass] %s failed:", kind, err);
        })
        .finally(() => {
          if (inFlight.get(kind) === asked) inFlight.delete(kind);
          this.leases.release(reading, asked);
          hidden.end();
        });
      return asked;
    };
    // The render a page's `ready` asked for while it runs: the field an
    // editor opens on (#2293). A pick of another field stops its work at
    // once, so the field clicked does not wait for one nobody will see.
    // Any other newer render lets it run on, as the value memo it fills is
    // the newer one's too.
    let opening: { asked: AbortController; target: unknown } | null = null;
    // A page written again, or one whose file changed under it, supersedes
    // everything asked of it before: those answers would be dropped or wrong,
    // and the work must not name the panel, or move what it shows, after the
    // file change or the new page's own request has (#1060).
    const rewrites = gate.onSuperseded(() => {
      for (const asked of inFlight.values()) asked.abort(new CanceledError(true));
      inFlight.clear();
    });
    let axisAsks = 0;
    let closed = false;
    // Compare With… offers this map to the others while it is open (#1070).
    const offered = subject.drawn
      ? this.compareViews.add({
        panel,
        name: () => subject.mapName?.() ?? panel.title,
        handle: () => gate.handle,
        drawn: subject.drawn,
      })
      : undefined;
    const listening = panel.webview.onDidReceiveMessage((m: unknown) => {
      if (!isPanelRequest(m)) return;
      // Cancel asks nothing of the file, so it skips the gate, which could
      // move the panel to another file; it only has to come from this page.
      if (m.type === "cancel") {
        if (m.page !== gate.page) return;
        for (const asked of inFlight.values()) asked.abort(new CanceledError());
        inFlight.clear();
        return;
      }
      if (!gate.admit(m, subject.current(), (current) => subject.adopt(current, m))) return;
      // The camera and click a side-by-side map follows (#1070).
      this.compareViews.heard(panel, m as unknown as { type: string } & Record<string, unknown>);
      switch (m.type) {
        case "ready":
        case "rerenderRequest": {
          const first = opening;
          opening = null;
          // A pick of the field being drawn lets the draw finish: the
          // newer render waits for it, and reads its values from the memo.
          if (first && inFlight.get("render") === first.asked && m.type === "rerenderRequest" &&
            subject.target !== undefined && subject.target(m) !== first.target) {
            first.asked.abort(new CanceledError(true, true));
          }
          const asked = serve("render", (signal) => subject.render(m, signal));
          // Read once `render` has taken the request in: an editor's
          // `ready` may move to the message its saved view names.
          if (m.type === "ready") opening = { asked, target: subject.target?.(m) };
          return;
        }
        case "pickMessage": {
          const refused = subject.pick?.(m);
          if (refused) post(refused);
          return;
        }
        case "exportCsv":
        case "exportSliceCsv":
          subject.exportCsv(m);
          return;
        case "copyView":
        case "saveView":
          // Copy View as JSON and Save View… (#1528). A view is saved
          // beside the PNG an export would write.
          void this.handleViewRequest(m.type, subject.exportPng.dir, m).then((outcome) =>
            post({ type: "viewDone", request: m.type, outcome }),
          );
          return;
        case "exportPng":
          // The Export PNG button lives in the panel HTML both render panels
          // share, so both answer it: a GRIB panel once did not, and the
          // composited image went nowhere, with no reply to resolve the
          // panel's "Exporting PNG…" status (#400). The reply closes that
          // loop, so a saved or canceled export does not look like one still
          // in flight.
          void this.handleExportPng(
            subject.exportPng.dir,
            m,
            this.unrevertedSince(subject.exportPng.document),
          ).then((outcome) => post({ type: "exportPngDone", outcome }));
          return;
        default: {
          // Read now: the gate can move to another handle while this waits.
          const reader = gate.handle;
          // A cross-section asks for its two axes at once, so no axis request
          // replaces another.
          const kind = m.type === "axisRequest" ? `axisRequest:${++axisAsks}` : m.type;
          serve(kind, (signal) => answerField(this.offThread, reader, subject, m, signal));
        }
      }
    });
    return {
      dispose: () => {
        closed = true;
        listening.dispose();
        rewrites.dispose();
        offered?.dispose();
        // Nobody is left to answer; a call the worker is running ends with it.
        for (const asked of inFlight.values()) asked.abort(new CanceledError());
        inFlight.clear();
        hidden.dispose();
      },
    };
  }
}

/** Run `work`, and once it has run for `afterMs` show a notification titled
 *  `title` whose Cancel aborts it (#1060). Work that ends sooner shows
 *  nothing. */
export async function afterDelayCancellable<T>(
  title: string,
  afterMs: number,
  work: (signal: AbortSignal) => Promise<T>,
): Promise<T> {
  const asked = new AbortController();
  let ended = false;
  const running = work(asked.signal).finally(() => {
    ended = true;
  });
  const timer = setTimeout(() => {
    if (ended) return;
    void vscode.window.withProgress(
      { location: vscode.ProgressLocation.Notification, title, cancellable: true },
      (_progress, token) => {
        token.onCancellationRequested(() => asked.abort(new CanceledError()));
        return running.then(() => undefined, () => undefined);
      },
    );
  }, afterMs);
  try {
    return await running;
  } finally {
    clearTimeout(timer);
  }
}

/** A spinner in the status bar while a render panel that is not on screen has
 *  work in flight (#1060). A panel on screen shows its own progress and
 *  Cancel, so the status bar says nothing for it. */
export class HiddenPanelProgress {
  private busy = 0;
  private done: (() => void) | undefined;
  private readonly watching: vscode.Disposable | undefined;

  constructor(private readonly panel: Pick<vscode.WebviewPanel, "visible" | "title" | "onDidChangeViewState">) {
    // A stand-in panel in a test may have no view state to watch.
    this.watching = panel.onDidChangeViewState?.(() => this.sync());
  }

  /** Work for the panel started. */
  start(): void {
    this.busy += 1;
    this.sync();
  }

  /** Work for the panel ended. */
  end(): void {
    this.busy = Math.max(0, this.busy - 1);
    this.sync();
  }

  /** Whether the spinner is up, for tests. */
  get showing(): boolean {
    return this.done !== undefined;
  }

  dispose(): void {
    this.busy = 0;
    this.watching?.dispose();
    this.sync();
  }

  private sync(): void {
    // `visible` is false for a panel in a background tab, and for one whose
    // panel was disposed.
    const want = this.busy > 0 && this.panel.visible === false;
    if (want && !this.done) {
      let resolve!: () => void;
      const ended = new Promise<void>((r) => (resolve = r));
      this.done = resolve;
      void vscode.window.withProgress(
        { location: vscode.ProgressLocation.Window, title: `Fieldglass: drawing ${this.panel.title}` },
        () => ended,
      );
    } else if (!want && this.done) {
      this.done();
      this.done = undefined;
    }
  }
}

/** Which reader handle a render panel's page was written from, and whether a
 *  request from that page may be served (#839, #959).
 *
 *  A render panel outlives the editor it was opened from. A document closed
 *  and opened again brings a new handle, on a file that may have changed, and
 *  every request the page makes names its field by a number in the file the
 *  page was written from. So the first request after the handle changes is not
 *  served; the panel decides what the new file holds for it (`adopt`). When it
 *  writes the page again (`rewrite`), anything the old page sent before it was
 *  replaced is still on its way with the old numbers, its `ready` included, so
 *  every page is written with a number of its own ({@link PanelHandleGate.page})
 *  and echoes it on every message. A message carrying another page's number is
 *  dropped (#1202), and the new page's other requests are dropped until its
 *  `ready`. Slice panels and GRIB panels both go through this, so the two
 *  cannot drift apart. */
export class PanelHandleGate<H> {
  private awaitingReady = false;
  private written = 0;
  // Set once the page's handle no longer holds what the document shows: the
  // document was read again (File: Revert File), or its new file has nothing
  // the page can draw. Cleared when the panel adopts a handle.
  private outdated = false;

  /** `leases`, when given, is held on the page's handle until the panel adopts
   *  another or is disposed (#1204): a revert or a reopen replaces the
   *  document's handle, and the old one stays open until the panel moves off
   *  it. */
  constructor(
    private pageHandle: H | undefined,
    private readonly leases?: { hold(handle: H, holder: object): void; release(handle: H | undefined, holder: object): void },
  ) {
    if (pageHandle) leases?.hold(pageHandle, this);
  }

  /** The handle to serve the page's requests from (#1338). After
   *  {@link admit} has let a request through, it is the document's handle
   *  when the document has one, and the one the panel kept when the
   *  document's editor has closed. It is `undefined` when the panel has no
   *  file it may draw: none was open when it opened, or the document was
   *  read again into bytes that did not open (see {@link outdate}). */
  get handle(): H | undefined {
    return this.outdated ? undefined : this.pageHandle;
  }

  /** The page's handle no longer holds what the document shows: the document
   *  was read again (File: Revert File), or its new file has nothing the page
   *  can draw. The handle stays held, so a panel that moves to the document's
   *  new handle on its next request lets go of it then (#1204). Until it
   *  moves, nothing is drawn from it: should the document have no handle at
   *  that request (the new bytes did not open), the
   *  panel says it has no file and lets go of the old one (#1338). */
  outdate(): void {
    if (this.pageHandle) this.outdated = true;
  }

  /** The number to write the page with, which it sends back on every message.
   *  A page written again for the same file (an imported colormap, say) keeps
   *  it: its numbers mean what the last page's did. */
  get page(): number {
    return this.written;
  }

  /** Whether to serve `m`, a request of `m.type` from the page numbered
   *  `m.page`, with `current` the document's handle now. When the handle has
   *  changed, `adopt` runs instead and says whether the request is served
   *  after all. */
  admit(m: { type: string; page?: unknown }, current: H | undefined, adopt: (current: H) => boolean): boolean {
    // A PNG export reads the page's own pixels, not the handle.
    if (m.type === "exportPng") return true;
    // From a page that has been replaced since. Its `ready` is not the new
    // page's: the old page can post one after the panel started writing the
    // new one, and it names the field by the old file's numbers.
    if (m.page !== this.written) return false;
    if (this.awaitingReady) {
      if (m.type !== "ready") return false;
      this.awaitingReady = false;
    }
    // Checked for the new page's ready as well: the handle can have changed
    // again while that page loaded, and its numbers are then the previous
    // file's.
    if (current && current !== this.pageHandle) return adopt(current);
    // Outdated with nothing to move to: the old file is not drawn as the
    // document's, and is no longer kept for it.
    if (this.outdated && !current) this.dispose();
    return true;
  }

  /** The page is being written again from `handle`'s file. */
  rewrite(handle: H): void {
    this.adopt(handle);
    this.written += 1;
    this.awaitingReady = true;
    this.supersede();
  }

  private readonly supersededListeners = new Set<() => void>();

  /** Call `listener` each time what was asked of the page so far is no longer
   *  wanted (#1060): the page is written again, or the panel answers that its
   *  changed file has nothing to draw until something is picked. */
  onSuperseded(listener: () => void): { dispose(): void } {
    this.supersededListeners.add(listener);
    return { dispose: () => this.supersededListeners.delete(listener) };
  }

  /** What was asked of the page so far is no longer wanted: its answers must
   *  not name the panel or move what it shows. */
  supersede(): void {
    for (const listener of [...this.supersededListeners]) listener();
  }

  /** The page stays as it is, and its numbers are read from `handle`'s file
   *  from now on. */
  keep(handle: H): void {
    this.adopt(handle);
  }

  /** The panel closed: let go of its handle. */
  dispose(): void {
    const old = this.pageHandle;
    this.pageHandle = undefined;
    this.outdated = false;
    this.leases?.release(old, this);
  }

  private adopt(handle: H): void {
    const old = this.pageHandle;
    this.pageHandle = handle;
    this.outdated = false;
    if (old === handle) return;
    this.leases?.hold(handle, this);
    this.leases?.release(old, this);
  }
}

/** Post `reply` to a render panel's page: every message the provider sends
 *  a render panel goes through here (#1808). */
function postReply(panel: vscode.WebviewPanel, reply: PanelReply): void {
  void panel.webview.postMessage(reply satisfies PanelReply);
}

/** Said when a panel is asked for something only the other kind of panel
 *  draws: arrows on a slice panel, a line or an axis on a GRIB panel. A page
 *  offers neither, so this answers a request no control sends. */
const NOT_FOR_THIS_PANEL = "not drawn on this panel";

/** The one answer to a request that reads the panel's field (#1808): from
 *  `reader`, the handle the panel's gate holds, or why there is none. The
 *  overlay, contour, probe and zonal handlers are the same for both kinds of
 *  panel; only the field each request names comes from `subject`. The field
 *  is read off the host's thread (#1060). */
async function answerField(
  run: OffThread<Handle>,
  reader: Handle | undefined,
  subject: PanelSubject,
  req: FieldRequest,
  signal: AbortSignal,
): Promise<PanelReply> {
  const asked = subject.field(req);
  if (!reader) return refusalFor(req, asked.index, FILE_UNREADABLE, true);
  const withheld = subject.withheld();
  if (withheld !== null) return refusalFor(req, asked.index, withheld, false);
  // The overlays are the field's own; the rest read the difference (#1070).
  if (asked.refused !== undefined && req.type !== "overlayRequest") {
    return refusalFor(req, asked.index, asked.refused, false);
  }
  switch (req.type) {
    case "overlayRequest":
      return projectOverlay(run, reader, asked, req, signal);
    case "contourRequest":
      return projectContours(run, reader, asked, req, signal);
    case "probeRequest":
      return probe(run, reader, asked, req, signal);
    case "zonalRequest":
      return zonal(run, reader, asked, req, signal);
    case "vectorRequest":
      return (await subject.vectors?.(reader, req, signal)) ?? refusalFor(req, asked.index, NOT_FOR_THIS_PANEL, false);
    case "lineRequest":
      return (await subject.line?.(reader, req, signal)) ?? refusalFor(req, asked.index, NOT_FOR_THIS_PANEL, false);
    case "axisRequest":
      return subject.axis?.(reader, req) ?? refusalFor(req, asked.index, NOT_FOR_THIS_PANEL, false);
  }
}

/** The arrows of `at.pair`, drawn over the map of `at.messageIndex`, as a
 *  `vectorResult` (#241, #1048): either kind of panel's answer to a
 *  `vectorRequest` once it has named its fields. `fields` addresses them as
 *  the handle does, messages or slices; `pair` is u and v by the index the
 *  page knows them by, which `vectorMismatch` reads too. `names` and `units`
 *  (u's and v's) are asked only once the arrows are drawn: a field Rust
 *  refuses has no name to read. The frame the components are in is the
 *  pair's own, which the file states (#805), or the one the request picked
 *  (#2199), and the reply says which, and what the pair's own rests on. */
async function projectPair(
  run: OffThread<Handle>,
  reader: Handle,
  req: VectorRequest,
  signal: AbortSignal,
  at: {
    messageIndex: number;
    pair: [number, number];
    fields: { u: GridField; v: GridField; over: GridField };
    names: () => [string, string];
    units: () => [string | null, string | null];
    /** The message the map draws, when the arrows' time, run and member are
     *  asked against it (#2198): a GRIB panel. A slice panel holds both at
     *  its slice. */
    map?: number;
  },
): Promise<VectorResultReply> {
  const { messageIndex } = at;
  const options = resolveRerenderOptions(req.options ?? {});
  const spacing = isNonNegativeInt(req.spacing) && req.spacing > 0 ? req.spacing : undefined;
  // The frame the row picked for a pair whose file does not plainly state
  // one (#2199); anything else is the pair's own.
  const componentFrame = req.componentFrame === "earth_relative" || req.componentFrame === "grid_relative"
    ? req.componentFrame
    : undefined;
  try {
    const arrows = await run.run(reader, "projectVectors", [{ ...at.fields, spacing, componentFrame }, options], signal);
    const [units, unitsV] = at.units();
    // Whether the two are at one level and one time (#1140). The arrows are
    // drawn either way, so a failure to ask leaves the note off.
    let mismatch: VectorMismatch | null = null;
    try {
      mismatch = reader.vectorMismatch(...at.pair);
    } catch {
      mismatch = null;
    }
    // And whether they are at the map's (#2198), level included (#2251).
    // u's, as v agrees with it or has said so above, and a map that is u or
    // v has the u-against-v note already.
    let mapMismatch: VectorMismatch | null = null;
    if (at.map !== undefined && at.map !== at.pair[0] && at.map !== at.pair[1]) {
      try {
        mapMismatch = reader.vectorMismatch(at.pair[0], at.map);
      } catch {
        mapMismatch = null;
      }
    }
    return {
      type: "vectorResult",
      seq: req.seq,
      messageIndex,
      xy: arrows.xy,
      segLengths: arrows.segLengths,
      referenceSpeed: arrows.referenceSpeed,
      referenceLength: arrows.referenceLength,
      pairing: arrows.pairing,
      pair: at.pair,
      pairNames: at.names(),
      units,
      unitsV,
      componentFrame: arrows.componentFrame,
      frameBasis: arrows.frameBasis,
      frameNote: arrows.frameNote,
      mismatch,
      mapMismatch,
    };
  } catch (err) {
    unlessSuperseded(err);
    return { type: "vectorResult", seq: req.seq, messageIndex, error: errorText(err), ...canceledMark(err) };
  }
}

/** Rethrow `err` when a newer request superseded the one it ends: its answer
 *  is dropped, not turned into an error the page would show (#1060). */
function unlessSuperseded(err: unknown): void {
  if (isSuperseded(err)) throw err;
}

/** `{ canceled: true }` when the user canceled the request `err` ends (#1060),
 *  so the page shows no error for it; nothing otherwise. */
function canceledMark(err: unknown): { canceled?: true } {
  return isCanceled(err) ? { canceled: true } : {};
}

// Project the requested overlay layers (coastline / graticule) onto the
// raster for the current options and post the pixel-space runs back. The
// forward projection runs in Rust (`projectOverlay`); this never decodes
// values, so toggling the overlay never re-decodes the grid. `seq` is
// echoed verbatim so the webview can drop a reply for a superseded request.
async function projectOverlay(
  run: OffThread<Handle>,
  reader: Handle,
  asked: RequestedField,
  req: OverlayRequest,
  signal: AbortSignal,
): Promise<OverlayReadyReply | OverlayErrorReply> {
  const options = resolveRerenderOptions(req.options ?? {});
  const layers: OverlayLayerPayload[] = [];
  const project = async (name: string, geom: OverlayGeometry) => {
    const projected = await run.run(
      reader,
      "projectOverlay",
      [asked.field, options, { latlon: geom.latlon, ringLengths: geom.ringLengths }],
      signal,
    );
    layers.push({ name, xy: projected.xy, segLengths: projected.segLengths });
  };
  try {
    // Vector layers first, then the graticule on top of them — the fixed
    // draw order the webview also strokes in.
    for (const layer of REQUESTED_VECTOR_LAYERS) {
      if (req[layer.flag]) await project(layer.name, loadVectorLayer(layer.asset));
    }
    if (req.graticule) await project("graticule", buildGraticule(Number(req.graticuleSpacing)));
    return { type: "overlayReady", messageIndex: asked.index, seq: req.seq, layers };
  } catch (err) {
    unlessSuperseded(err);
    // Correlate the failure with the in-flight request (`seq`) so the
    // panel can resolve it and re-arm the overlay, rather than dead-ending
    // with the overlay channel still waiting (webview/render-panel/channels.ts),
    // `lastOverlayKey` set and a blank overlay.
    return { type: "overlayError", messageIndex: asked.index, seq: req.seq, error: errorText(err), ...canceledMark(err) };
  }
}

// Project the field's contour isolines onto the current raster (#238).
// Unlike the geographic overlays this decodes values, so it rides the same
// handle as a render; `seq` lets the panel drop a superseded reply. A
// difference-map contour traces the combined field, not field A (#329).
async function projectContours(
  run: OffThread<Handle>,
  reader: Handle,
  asked: RequestedField,
  req: ContourRequest,
  signal: AbortSignal,
): Promise<ContourReadyReply | ContourErrorReply> {
  const interval = resolveInterval(req.interval);
  try {
    // Over the range the map was drawn with, so the automatic levels of a
    // difference or a direction are the map's (#1972).
    const options = withPaletteDefault(
      resolveRerenderOptions(req.options ?? {}),
      paletteDefaultOf(loadNative(), asked.palette),
    );
    const c = await run.run(reader, "projectContours", [asked.target, options, { interval }], signal);
    return { type: "contourReady", messageIndex: asked.index, seq: req.seq, xy: c.xy, segLengths: c.segLengths };
  } catch (err) {
    unlessSuperseded(err);
    return { type: "contourError", messageIndex: asked.index, seq: req.seq, error: errorText(err), ...canceledMark(err) };
  }
}

// Read the field under a clicked pixel (#172). A click on a difference map
// reads the combined field, not field A (#329).
async function probe(
  run: OffThread<Handle>,
  reader: Handle,
  asked: RequestedField,
  req: ProbeRequest,
  signal: AbortSignal,
): Promise<ProbeResultReply> {
  const options = withPaletteDefault(
    resolveRerenderOptions(req.options ?? {}),
    paletteDefaultOf(loadNative(), asked.palette),
  );
  const px = Math.max(0, Math.floor(req.px));
  const py = Math.max(0, Math.floor(req.py));
  try {
    const result = await run.run(reader, "probePixel", [asked.target, options, px, py], signal);
    return { type: "probeResult", seq: req.seq, messageIndex: asked.index, result };
  } catch (err) {
    unlessSuperseded(err);
    // A probe never blocks the user; swallow and report nothing.
    return { type: "probeResult", seq: req.seq, messageIndex: asked.index, result: null };
  }
}

// The field's zonal mean (#240). A refusal travels with the reply, because
// the reason — a rotated or projected grid has no latitude circles to average
// along — is what the panel should say instead of an empty plot. A
// difference map's is the combined field's, not field A's (#1208).
async function zonal(
  run: OffThread<Handle>,
  reader: Handle,
  asked: RequestedField,
  req: ZonalRequest,
  signal: AbortSignal,
): Promise<ZonalResultReply> {
  try {
    const result = await run.run(reader, "zonalMean", [asked.target], signal);
    return { type: "zonalResult", seq: req.seq, messageIndex: asked.index, result, error: null };
  } catch (err) {
    unlessSuperseded(err);
    return {
      type: "zonalResult",
      seq: req.seq,
      messageIndex: asked.index,
      result: null,
      error: errorText(err),
      ...canceledMark(err),
    };
  }
}

/** A render panel's last picture, by the handle and the request that drew
 *  it (#1065). */
interface LastDrawn {
  kept?: { reader: Handle; fileB: Handle | undefined; key: string; rendered: RenderedGrid };
}

/** The variable a saved view's selection names (#1065), among `variables`:
 *  its index when the file holds a readable variable of that name, else
 *  the name it no longer holds (`lost`). A view that names no variable (no
 *  selection, or a GRIB message's) is lost too, with `lost` empty and `why`
 *  saying so: the panel asks for a pick rather than drawing a variable the
 *  view did not name, as a GRIB panel asks for a message (#1528). */
export function restoredVariableIndex(
  variables: readonly VariableInfo[],
  selection: ViewSelection | undefined,
): { index: number | null; lost?: string; why?: string } {
  if (!selection || selection.kind !== "variable") {
    return {
      index: null,
      lost: "",
      why: selection ? "This view names a GRIB message, not a variable" : "This view names no variable",
    };
  }
  const v = variables.find((x) => x.name === selection.variable && readable(x));
  if (!v) return { index: null, lost: selection.variable };
  // A step the file no longer has is not drawn as another one: the view
  // is lost as a gone variable's is.
  const why = sliceMisfit(v, selection);
  return why === null ? { index: v.index } : { index: null, lost: selection.variable, why };
}

/** Why the slice `selection` holds no longer fits `v`, the variable of its
 *  name in a file read again (#1065), or `null` when it fits: the axes it
 *  names are still `v`'s and every step it holds is still in the file. A
 *  step past a dimension's end is not clamped to its last, which would
 *  draw another time or level than the view's. */
export function sliceMisfit(v: VariableInfo, selection: Extract<ViewSelection, { kind: "variable" }>): string | null {
  const at = sliceFromSelection(v, selection);
  if (!at) return `${v.name} no longer has the dimensions its view was drawn on`;
  const steps = at.sliceIndices.values();
  for (const [i, d] of v.dims.entries()) {
    const step: number = steps.next().value ?? 0;
    if (i === at.yDim || i === at.xDim) continue;
    if (step >= d.length) {
      return `${v.name} no longer has step ${step + 1} of ${d.name}, which now has ${d.length}`;
    }
  }
  return null;
}

/** The URI schemes a saved view's file may be opened again from after a
 *  window reload (#1065) or from a view file (#1528): a file on the machine
 *  the extension runs on. In a remote window that is the remote, whose
 *  files the extension also sees as `file:`, so `vscode-remote:` is not
 *  needed and is no longer taken (#1528). */
const FILE_SCHEMES: readonly string[] = ["file"];

/** Whether a `file:` URI names a file on this machine: no host, or
 *  `localhost`. A view is data, and `file://server/share/t.grib2` would
 *  have Windows reach a network share on its say-so (#1528). */
export function isLocalFile(uri: vscode.Uri): boolean {
  return uri.scheme === "file" && (uri.authority === "" || uri.authority.toLowerCase() === "localhost");
}

/** `uri` with a `localhost` host dropped: the same file, whose `fsPath` is
 *  then a local path rather than a UNC one. */
export function localFile(uri: vscode.Uri): vscode.Uri {
  return uri.authority === "" ? uri : uri.with({ authority: "" });
}

/** How Copy View, Save View and PNG export ended (#1528). */
export type ViewOutcome = PngExportOutcome | { status: "copied" };

/** `source` as a saved view at `viewFile` names it: relative to the view's
 *  folder when the source is a local file in that folder (`./name`) or
 *  below it, else unchanged. */
export function relativeSource(source: string, viewFile: vscode.Uri): string {
  let uri: vscode.Uri;
  try {
    uri = vscode.Uri.parse(source, true);
  } catch {
    return source;
  }
  if (!isLocalFile(uri) || !isLocalFile(viewFile)) return source;
  const rel = path.posix.relative(path.posix.dirname(viewFile.path), uri.path);
  if (rel === "" || rel.startsWith("..") || path.posix.isAbsolute(rel)) return source;
  return besideOrBelow(rel.split("/"));
}

/** Path parts as a relative source: percent-encoded, and a file beside the
 *  view written `./name`, so a bare name means only a name with nothing to
 *  say where the file was ({@link isBareName}). */
function besideOrBelow(parts: readonly string[]): string {
  const rel = parts.map(encodeURIComponent).join("/");
  return parts.length === 1 ? `./${rel}` : rel;
}

/** `source` as a PNG exported to `pngFile` names it (#1528): `./name` for a
 *  file beside the PNG, a path relative to the PNG's folder, `..` steps
 *  allowed, when the two share a folder below the root of their drive, else
 *  the file's name alone, which Open View warns of. Never
 *  an absolute path or URI, which would carry the user's folder names (and
 *  so their user name) with a picture they share. A source that is not a
 *  local file is named by the last part of its path. */
export function pngSource(source: string, pngFile: vscode.Uri): string {
  let uri: vscode.Uri | undefined;
  try {
    uri = vscode.Uri.parse(source, true);
  } catch {
    uri = undefined;
  }
  const base = (p: string) => encodeURIComponent(path.posix.basename(p));
  if (!uri) return base(source);
  if (!isLocalFile(uri) || !isLocalFile(pngFile)) return base(uri.path);
  const from = path.posix.dirname(pngFile.path).split("/").filter((x) => x !== "");
  const to = uri.path.split("/").filter((x) => x !== "");
  // The folders both lie in, from the root down; the file's own name is
  // never one.
  let shared = 0;
  const folders = to.slice(0, -1).values();
  for (const part of from) {
    const next = folders.next();
    if (next.done || next.value !== part) break;
    shared++;
  }
  // Beside the PNG, even at a root: `./name` says no more than where the
  // PNG is.
  if (shared === from.length && to.length - shared === 1) return besideOrBelow(to.slice(shared));
  // Only a folder below a drive's root: `/c:` alone is a root on Windows.
  const roots = /^[A-Za-z]:$/.test(to[0] ?? "") ? 1 : 0;
  if (shared <= roots) return base(uri.path);
  return besideOrBelow([...from.slice(shared).map(() => ".."), ...to.slice(shared)]);
}

/** Whether a view's `source.uri` names its file by name alone: no scheme
 *  and no folder, which {@link resolveViewSource} reads as a file beside the
 *  view (#1528). */
export function isBareName(source: string): boolean {
  return !/^[A-Za-z][A-Za-z0-9+.-]*:/.test(source) && !source.includes("/");
}

/** A bare name as the user would write it: percent-decoded when it decodes. */
function decodedName(source: string): string {
  try {
    return decodeURIComponent(source);
  } catch {
    return source;
  }
}

/** A view's `source.uri` as an absolute URI string: a URI with a scheme as
 *  it stands, and a relative path (no scheme) resolved against the folder
 *  of `viewFile`. The result is held to the allowlist a restored panel is:
 *  a scheme this build opens, and for `file:` this machine. Otherwise the
 *  reason, worded to follow "the view in <name>". */
export function resolveViewSource(source: string, viewFile: vscode.Uri): string | { reason: string } {
  const named = JSON.stringify(source);
  let uri: vscode.Uri;
  if (/^[A-Za-z][A-Za-z0-9+.-]*:/.test(source)) {
    try {
      uri = vscode.Uri.parse(source, true);
    } catch {
      return { reason: `names its file as ${named}, which is not a URI.` };
    }
  } else {
    let rel: string;
    try {
      rel = decodeURIComponent(source);
    } catch {
      return { reason: `names its file as ${named}, which is not a path.` };
    }
    if (rel.startsWith("/")) return { reason: `names its file as ${named}, an absolute path rather than a URI.` };
    uri = vscode.Uri.joinPath(viewFile, "..", rel);
  }
  if (!FILE_SCHEMES.includes(uri.scheme)) {
    return { reason: `names its file at ${named}, and Fieldglass opens a view only from file:.` };
  }
  if (!isLocalFile(uri)) {
    return { reason: `names its file on the host ${JSON.stringify(uri.authority)}, and Fieldglass opens a view only from a file on this machine.` };
  }
  return localFile(uri).toString();
}

/** The files the Explorer offers "Open in Fieldglass" on, as its
 *  messages name them, from the one list of formats (#1069). */
const EXPLORER_FILES_PHRASE = explorerFilesPhrase();

/** The view type "Open in Fieldglass" opens `uri` with, by its name, as
 *  `package.json` registers them (#1980, #1062): the TIFF one for `.tif`
 *  and `.tiff`, the HDF5 one for `.h5`, `.hdf5` and `.he5`, and the
 *  viewer's own for every name it claims. `undefined` for any other name.
 *  Any case, as the Explorer menu's patterns take. */
export function openWithViewType(uri: vscode.Uri): string | undefined {
  // The endings come from the one list of formats (#1069).
  const format = formatByName(uri.path.slice(uri.path.lastIndexOf("/") + 1));
  switch (format?.editor) {
    case "tiff":
      return FieldglassEditorProvider.viewTypeTiff;
    case "hdf5":
      return FieldglassEditorProvider.viewTypeHdf5;
    case "viewer":
      return FieldglassEditorProvider.viewType;
    default:
      return undefined;
  }
}

/** A CSV's size as the export's question says it. */
export function csvSizeText(bytes: number): string {
  const mb = bytes / (1024 * 1024);
  return mb < 1 ? "under 1 MB" : `about ${Math.round(mb)} MB`;
}

/** The colormap a map is drawn in when neither the user nor the field
 *  chose one (#1062): `fieldglass.colormap.default`, or `undefined` for
 *  the renderer's own default. */
function configuredColormap(): string | undefined {
  const native = loadNative();
  return defaultColormap(knownColormaps(), native?.colormaps()[0]?.name);
}

/** `options` with `colormap` filled in where no colormap or imported table
 *  is named, after a field's own default (#1972) has had its say. */
export function withSettingColormap(options: RenderOptions, colormap: string | undefined): RenderOptions {
  if (colormap === undefined || options.colormap !== undefined || options.colormapTable !== undefined) return options;
  return { ...options, colormap };
}

/** The setting name the Explorer menu's Open Zarr Store reads for the
 *  folders in the workspace that are stores. */
export const ZARR_STORE_FOLDERS_KEY = "fieldglass.zarrStoreFolders";

/** The files whose folder is a Zarr store: a v3 node's metadata, and a v2
 *  group's or array's. */
const ZARR_METADATA_GLOB = "**/{zarr.json,.zgroup,.zarray}";

/** How many metadata files the search reads, so a workspace of many stores
 *  costs a bounded search. A store past it is still offered when its folder
 *  is named `.zarr`, and Open Zarr Store… opens any. */
const MAX_STORE_FOLDERS = 5000;

/** The stores among the folders that hold the metadata files `found`, once
 *  each, as the Explorer's `resourcePath` names them: a local file's
 *  `fsPath`, and any other's path. A store's groups and arrays hold
 *  metadata of their own, and are not stores, so a folder inside another
 *  listed one is left out: only the top-most is offered. */
export function zarrStoreFolderPaths(found: readonly vscode.Uri[]): string[] {
  const folders = [...new Set(found.map((u) => path.dirname(u.scheme === "file" ? u.fsPath : u.path)))];
  const under = (folder: string, outer: string, sep: string) => folder.startsWith(outer.endsWith(sep) ? outer : outer + sep);
  const inside = (folder: string, outer: string) => folder !== outer && (under(folder, outer, "/") || under(folder, outer, "\\"));
  return folders.filter((folder) => !folders.some((outer) => inside(folder, outer)));
}

/** The workspace's `search.exclude` and `files.exclude` patterns as one
 *  glob for `findFiles`, so the search for stores skips what the user's
 *  own searches skip, such as `node_modules`. A pattern turned on with a
 *  `when` clause, or holding braces, which one glob cannot nest, is not
 *  taken. `undefined` when there is none. */
export function searchExcludeGlob(): string | undefined {
  const patterns = new Set<string>();
  for (const section of ["search", "files"]) {
    const table = vscode.workspace.getConfiguration(section).get<Record<string, unknown>>("exclude") ?? {};
    for (const [pattern, on] of Object.entries(table)) {
      if (on !== true || /[{}]/.test(pattern)) continue;
      const bare = pattern.replace(/\/+$/, "");
      patterns.add(bare);
      // A folder's pattern names the folder; its files are what is found.
      if (!bare.endsWith("/**")) patterns.add(bare + "/**");
    }
  }
  return patterns.size === 0 ? undefined : `{${[...patterns].join(",")}}`;
}

/** Runs one search at a time for a result that only the latest search may
 *  set: a new search cancels the one before it, and a result that arrives
 *  after a newer search started is dropped. */
export class LatestSearch<T> {
  private running: vscode.CancellationTokenSource | undefined;

  /** Run `search`, then `apply` its result unless a newer search began in
   *  the meantime. A search that throws applies `fallback`. */
  async run(
    search: (token: vscode.CancellationToken) => Thenable<T>,
    apply: (result: T) => Thenable<unknown> | void,
    fallback: T,
  ): Promise<void> {
    this.running?.cancel();
    this.running?.dispose();
    const mine = new vscode.CancellationTokenSource();
    this.running = mine;
    let result = fallback;
    try {
      result = await search(mine.token);
    } catch (err) {
      if (!mine.token.isCancellationRequested) console.error("[Fieldglass] listing the workspace's Zarr stores failed:", err);
    }
    if (mine.token.isCancellationRequested || this.running !== mine) return;
    await apply(result);
  }

  /** Cancel the search running, if any. */
  dispose(): void {
    this.running?.cancel();
    this.running?.dispose();
    this.running = undefined;
  }
}

/** Keep {@link ZARR_STORE_FOLDERS_KEY} set to the paths of the workspace's
 *  folders that hold Zarr metadata, as the Explorer names them in
 *  `resourcePath` (a local file's `fsPath`, a remote one's path), so the
 *  Explorer offers Open Zarr Store on a store whatever it is named
 *  (#1062). Searched again as metadata files come and go. */
function watchZarrStoreFolders(): vscode.Disposable[] {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const latest = new LatestSearch<string[]>();
  const refresh = () =>
    latest.run(
      async (token) =>
        zarrStoreFolderPaths(await vscode.workspace.findFiles(ZARR_METADATA_GLOB, searchExcludeGlob(), MAX_STORE_FOLDERS, token)),
      (paths) => vscode.commands.executeCommand("setContext", ZARR_STORE_FOLDERS_KEY, paths),
      [],
    );
  const later = () => {
    if (timer) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = undefined;
      void refresh();
    }, 500);
  };
  void refresh();
  const watcher = vscode.workspace.createFileSystemWatcher(ZARR_METADATA_GLOB, false, true, false);
  return [
    watcher,
    watcher.onDidCreate(later),
    watcher.onDidDelete(later),
    vscode.workspace.onDidChangeWorkspaceFolders(later),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration("search.exclude") || e.affectsConfiguration("files.exclude")) later();
    }),
    {
      dispose: () => {
        if (timer) clearTimeout(timer);
        latest.dispose();
      },
    },
  ];
}

/** Whether `uri` is a folder. A selection in the Explorer can hold a folder
 *  named like a TIFF, which no editor opens. */
async function isFolder(uri: vscode.Uri): Promise<boolean> {
  try {
    return ((await vscode.workspace.fs.stat(uri)).type & vscode.FileType.Directory) !== 0;
  } catch {
    // Gone or unreadable: the editor reports that when it opens the file.
    return false;
  }
}

/** The page of a render panel that could not be opened again after a
 *  window reload (#1065): what happened, in place of an empty panel. No
 *  script runs on it. */
export function unrestorableHtml(reason: string): string {
  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<style>body { font-family: var(--vscode-font-family); color: var(--vscode-foreground); padding: 1em 1.5em; }</style>
</head>
<body>
<h2>Nothing drawn</h2>
<p id="reason">${escapeHtml(reason)}</p>
</body>
</html>`;
}

/** The message of `listed` that `restoring`, an editor page's saved
 *  selection (#1065), names: the one of its identity at its index, else the
 *  only one of its identity. `undefined` when it names none, or more than
 *  one with none at its index, or carries no identity to check it by. As
 *  the page finds a saved Field B (#959). */
export function restoredMessage(listed: readonly MessageListing[], restoring: unknown): number | undefined {
  const sel = readSelection(restoring);
  if (!sel || sel.kind !== "message" || sel.key === null) return undefined;
  const saved = sel.key;
  // On the fields both have: a fingerprint may gain one in a patch.
  const same = listed.filter((m) => sameFingerprint(saved, m.fingerprint));
  const m = same.find((x) => x.index === sel.index) ?? (same.length === 1 ? same[0] : undefined);
  return m?.index;
}

/** Whether `spec`, the slice an editor page restored, is of the variable
 *  `restoring`, its saved selection, names (#1065): a variable of the
 *  file's, of that name, that this build can read. */
export function restoredVariable(variables: readonly VariableInfo[], spec: SliceSpec, restoring: unknown): boolean {
  const sel = readSelection(restoring);
  if (!sel || sel.kind !== "variable") return false;
  const v = variables.find((x) => x.index === spec.variableIndex);
  // Only the steps the view held, not ones the page clamped into range.
  return !!v && v.name === sel.variable && readable(v) && sliceMisfit(v, sel) === null;
}

/** A GRIB message's identity as one string, for comparing two (#959). The
 *  identity is Rust's (`MessageInfo.fingerprint`), so no code table is rebuilt
 *  here; both sides of a comparison come from the same addon, which writes the
 *  keys in one order. */
export function messageKey(m: Pick<MessageListing, "fingerprint">): string {
  return JSON.stringify(m.fingerprint);
}

/** Whether two listings of a GRIB file hold the same messages in the same
 *  places, so an index into one means the same message in the other. */
function sameMessages(
  a: ReadonlyArray<Pick<MessageListing, "fingerprint" | "offsetBytes" | "totalLengthBytes">>,
  b: ReadonlyArray<Pick<MessageListing, "fingerprint" | "offsetBytes" | "totalLengthBytes">>,
): boolean {
  const others = b.values();
  return a.length === b.length && a.every((m) => {
    const n = others.next().value;
    return n !== undefined &&
      m.offsetBytes === n.offsetBytes &&
      m.totalLengthBytes === n.totalLengthBytes &&
      messageKey(m) === messageKey(n);
  });
}

/** What a panel says when it has no file to draw from: its document was read
 *  again (File: Revert File) into bytes that did not open, and the old file is
 *  not drawn as the document's (#1338, #1350). */
export const FILE_UNREADABLE = "This file can no longer be read.";

/** What a panel says of a render the user canceled (#1060). */
export const RENDER_CANCELED = "Canceled. The picture shown is the one drawn before.";

/** The answer to a render the user canceled (#1060), for the field `index`. */
function canceledRender(index: number, ask: { seq?: number }): GridErrorMessage {
  return { type: "gridError", messageIndex: index, error: RENDER_CANCELED, ...ask, canceled: true };
}

/** Said in place of drawing when a GRIB panel's message is not exactly once in
 *  its changed file (#959). */
export const MESSAGE_GONE = "This message is no longer in the file (or is ambiguous); pick one.";

// ---------------------------------------------------------------------------
// Render-panel wire payload
// ---------------------------------------------------------------------------

export interface GridReadyMessage {
  type: "gridReady";
  /** The `seq` of the render request this answers, when it had one. */
  seq?: number;
  messageIndex: number;
  rgba: Uint8Array;
  width: number;
  height: number;
  /** `null` when no cell had a value to take a range from (#871). */
  usedMin: number | null;
  usedMax: number | null;
  /** The whole range result (#1155): which ends were given and how many
   *  cells fell outside the range. */
  range: ColorRange;
  /** {@link RenderedGrid.maskedPixels}: how many pixels of the map show no
   *  data, which the color bar's no-data swatch keys on (#1064). */
  maskedPixels: number;
  /** {@link RenderedGrid.nonPositivePixels}: of those, how many are at or
   *  below zero under log10, which the swatch's label names (#1064). */
  nonPositivePixels: number;
  /** Equirectangular extent actually rendered, echoed so the panel can
   *  pre-fill the manual-bounds inputs. `null` for source projection. */
  usedLatMin: number | null;
  usedLatMax: number | null;
  usedLonMin: number | null;
  usedLonMax: number | null;
  projectionSummary: string;
  /** The options this render was drawn with, after the provider's own
   *  fallback to the source view. The panel reads the image's geometry from
   *  it (#1114): `orientation` for which way up the rows are, and `projection`,
   *  `projectionPreset`, `centerLat`, `centerLon` and the `bounds*` edges for
   *  where its pixels fall. The rails, the probe, the overlays and the zoom
   *  and pan gestures follow the image drawn, not the controls, which a
   *  render still on its way will follow. */
  options: RenderOptions;
  /** The panel heading for the field actually drawn, composed by
   *  {@link composeTitleLine}. Sent with every render because a NetCDF panel
   *  switches variables inside one webview; the heading baked into the initial
   *  HTML describes only the variable it opened on. */
  titleLine: string;
  /** Units of the field actually drawn, for the probe readout. Same reason as
   *  {@link GridReadyMessage.titleLine}: frozen units put one variable's unit
   *  against another variable's numbers. */
  parameterUnits: string;
  /** Whether the field actually drawn holds whole numbers (#1950): a variable
   *  stored as integers with no fractional scale or offset, which every
   *  readout then writes without decimals. Sent with every render, for the
   *  reason {@link GridReadyMessage.parameterUnits} is. `false` for a GRIB
   *  message, a float and a fractionally scaled integer, and for a Compare map. */
  wholeNumbers: boolean;
  /** The PNG export's default filename for the field actually drawn. Same
   *  reason as {@link GridReadyMessage.titleLine}: a slice panel's export was
   *  named after the variable it opened on (#822). */
  defaultPngName: string;
  /** The units {@link GridReadyMessage.summary}'s figures are said in
   *  (#1059): the field's own; for a combined map, A's when B's are the same
   *  unit ({@link combinedInUnitsOfA}), and `""` otherwise. */
  summaryUnits: string;
  /** {@link RenderedGrid.summary}: the field drawn in brief, which the map's
   *  text for a screen reader states (#1059). `null` when no grid point has a
   *  value. */
  summary: FieldSummary | null;
  /** The band-limit note for the map actually drawn, composed by
   *  {@link composeTruncationNote} from `RenderedGrid.truncation`, or `null`
   *  when the map carries every wavenumber its file holds. Sent with every
   *  render, null included, because a Compare map takes the label of either
   *  operand (#814): the note baked into the initial HTML is field A's alone. */
  truncationNote: string | null;
  /** Why the map is in the colors its `options` name when the user chose
   *  none (#1972), as Rust words it ("diverging, centered on 0: difference",
   *  "cyclic: direction"); `null` when they are the user's or the plain
   *  default. The page shows it beside the colormap. */
  paletteNote?: string | null;
  /** A slice panel's answer for the slice actually drawn (#822): its grid
   *  family (`null` when it could not be placed) and whether it can be
   *  reprojected. The projection picker follows it, because the picker can
   *  move onto a variable or axis pair with a different answer.
   *  `placed` is {@link offersOverlays} for it: whether the overlays,
   *  contours and arrows apply (#840). `supports` is which point operations
   *  it takes (#945). `unavailable` is {@link unavailableControls} for it:
   *  the controls the panel hides for it, and why, which the "Not available
   *  for this grid" line says (#1036). Absent for a GRIB panel, which draws
   *  one field. */
  sliceGrid?: SliceAnswer;
  /** A slice panel's slice actually drawn, which the subtitle names by its
   *  coordinates (#1041). The rails, the probe, the line plot, the zonal
   *  average, the overlays and the CSV export read it too (#1145), not the
   *  pickers. Absent for a GRIB panel. */
  slice?: SliceSpec;
  /** Field B's indices when the map drawn is a difference of two slices of
   *  the same variable, `null` when it is not (#1041). Absent for a GRIB
   *  panel. */
  compareSliceIndicesB?: number[] | null;
  /** The message an editor's render drew when its page asked for another
   *  from its list (#1055). Absent otherwise. */
  picked?: PickedMessage;
  /** The Compare rider the map drawn combined with, as the provider took it
   *  (after its own fallback to a single field), or `null` for a single
   *  field (#1145). The probe, the contours and the CSV export follow it, not
   *  the Compare controls, which a render still on its way will follow.
   *  Absent only from a message built outside a render panel. */
  compare?: GribCompare | NetcdfCompare | CrossRider | null;
}

/** A slice's answers as the render panel takes them; see
 *  {@link GridReadyMessage.sliceGrid}. */
export interface SliceAnswer {
  label: string | null;
  reprojectable: boolean;
  placed: boolean;
  supports: GridSupport;
  unavailable: UnavailableGroup[];
}

/** The answers for a slice from its `SliceGrid`, or for one the handle could
 *  not place (`null`): no family, the source view alone, no overlays, and no
 *  point operation. A slice panel exports a CSV, and has a Vectors row when
 *  `arrows` says so: when its file holds two variables to pick a pair from
 *  (#1048). */
export function sliceAnswer(grid: SliceGrid | null, arrows = false): SliceAnswer {
  const label = grid?.label ?? null;
  const reprojectable = grid?.reprojectable ?? false;
  const supports = grid?.supports ?? NO_SUPPORT;
  return {
    label,
    reprojectable,
    placed: offersOverlays(grid?.placement),
    supports,
    unavailable: unavailableControls(
      { reprojectable, placement: grid?.placement, label, supports },
      { arrows, csv: true },
    ),
  };
}

/** The `seq` to echo in a render answer to `m`: its own for a `ready` or
 *  `rerenderRequest`, nothing for any other request (an overlay's or a probe's
 *  seq belongs to its own reply, not to a render answer). */
function answeredSeq(m: { type?: string }): { seq?: number } {
  return m.type === "ready" || m.type === "rerenderRequest" ? seqOf(m) : {};
}

/** A request's `seq`, when it sent a number, to echo in the answer. */
function seqOf(m: unknown): { seq?: number } {
  const seq = (m as { seq?: unknown } | null)?.seq;
  return typeof seq === "number" ? { seq } : {};
}

/** `gridError`: a render the provider could not draw. */
export interface GridErrorMessage {
  type: "gridError";
  /** The `seq` of the render request this answers. Absent when the host
   *  refuses on its own. */
  seq?: number;
  messageIndex: number;
  error: string;
  /** The heading for the field the failed render was asked for (#1388): a
   *  slice panel's variable, or a GRIB panel's message. The page names it,
   *  and a slice panel clears a picture of another variable, so the heading
   *  never names a field that is not the one picked. Absent when nothing can
   *  be named (the file cannot be read, or a field is to be picked). */
  titleLine?: string;
  /** A slice panel's answers for the slice it was asked to draw (#839). The
   *  picker and the Overlay row follow the slice the user picked whether or
   *  not it drew, so a failed render does not leave them on the previous
   *  slice's answer. Absent for a GRIB panel. */
  sliceGrid?: SliceAnswer;
  /** As {@link GridReadyMessage.picked}, for a message that failed to draw. */
  picked?: PickedMessage;
  /** The panel has no handle, because its document was read again into bytes
   *  that did not open (File: Revert File). Closing the editor does not set
   *  this: the panel keeps its handle then (#1338). The answer is about the
   *  handle, not the slice, so the panel withdraws the map targets without
   *  saving that as the user's choice (#839). */
  handleGone?: boolean;
  /** The variable the panel was showing is gone from a file that changed, and
   *  nothing was drawn: the panel asks for a variable to be picked (#839). */
  pickVariable?: boolean;
  /** A changed file has no variable left to draw, and the page is not written
   *  again: a color range refused of a variable read from the old file no
   *  longer stands (#1194). */
  noVariables?: boolean;
  /** A GRIB panel's message is not exactly once in its changed file, and
   *  nothing was drawn: these are the new file's messages, to pick one from
   *  (#959). */
  pickMessages?: CompareFieldOption[];
  /** The color range Rust refused, as fields (#1155): the panel shows
   *  `rangeMessage` at the min/max field `rangeRefusal.end` names. Absent for
   *  every other failure. */
  rangeRefusal?: RangeRefusal;
  /** Rust's own words for `rangeRefusal`, without the "render failed" prefix. */
  rangeMessage?: string;
  /** The variable drawn, or Field B's, has a dimension of length 0, so there
   *  are no cells to draw (#1425). Not a failure: `error` is Rust's words
   *  naming the dimension, without the "render failed" prefix, and the page
   *  shows them as a plain status, as it shows "no values" (#871). */
  nothingToDraw?: boolean;
  /** The user canceled the render (#1060). Not a failure: the picture on
   *  screen stays, and `error` says so without the "render failed" prefix. */
  canceled?: true;
  /** The editor opened on a file of many fields, and none has been picked
   *  from its list yet (#1055). Not a failure: nothing was decoded, and
   *  `error` asks for a pick, which the page shows as a plain status. Sent
   *  with `pickMessages` or `pickVariable`. */
  choose?: true;
}

/** The API error `code` the addon put on a thrown error (#1155), or `null`
 *  for anything else. */
export function errorCode(err: unknown): string | null {
  if (typeof err !== "object" || err === null) return null;
  const { code } = err as { code?: unknown };
  return typeof code === "string" ? code : null;
}

/** The refused color range a render threw, as the addon puts it on the error
 *  (`code` and `rangeRefusal`, #1155), ready to spread into a `gridError`.
 *  Empty for any other failure, so the panel never matches on the wording. */
export function rangeRefusalOf(
  err: unknown,
): Pick<GridErrorMessage, "rangeRefusal" | "rangeMessage"> {
  if (typeof err !== "object" || err === null) return {};
  const { rangeRefusal, message } = err as { rangeRefusal?: unknown; message?: unknown };
  if (typeof rangeRefusal !== "object" || rangeRefusal === null) return {};
  return {
    rangeRefusal: rangeRefusal as RangeRefusal,
    rangeMessage: typeof message === "string" ? typesetDataEnd(message) : undefined,
  };
}

/** A range refusal's words with the end it read off the data typeset as the
 *  color bar writes it, a true minus (U+2212) for a hyphen (#1420). Rust
 *  writes that end in ASCII, as the browser host shows it, and follows it
 *  with "(taken from the data)"; typed values echoed in the sentence keep
 *  the form the fields hold, so only that number is touched. A non-finite
 *  end (`-inf`, `NaN`) is left as written. */
export function typesetDataEnd(message: string): string {
  return message.replace(
    /(-?[0-9][0-9.e+-]*) \(taken from the data\)/,
    (_all, end: string) => `${typesetMinus(end)} (taken from the data)`,
  );
}

/** The indices a line is read at: the slice on screen, with the probed cell
 *  written into its two horizontal positions (#172).
 *
 *  `null` when the request cannot name a cell on this slice — an axis or cell
 *  that is not a non-negative integer, or indices too short to hold the
 *  horizontal axes — rather than a line through some other cell. The entry for
 *  `alongDim` is left as it is: the native call ignores it. */
export function lineIndices(spec: SliceSpec, gridI: unknown, gridJ: unknown): number[] | null {
  if (!isNonNegativeInt(gridI) || !isNonNegativeInt(gridJ)) return null;
  if (spec.yDim >= spec.sliceIndices.length || spec.xDim >= spec.sliceIndices.length) return null;
  const indices = spec.sliceIndices.slice();
  indices[spec.yDim] = gridJ;
  indices[spec.xDim] = gridI;
  return indices;
}

/** Sanitize the webview's contour interval into a positive number or
 *  `undefined` (automatic levels) — never a zero, negative, or non-finite
 *  value that would confuse the native level picker. */
export function resolveInterval(interval: unknown): number | undefined {
  return typeof interval === "number" && Number.isFinite(interval) && interval > 0
    ? interval
    : undefined;
}

/** The vector layers an `OverlayRequest` can ask for, paired with the asset
 *  each one loads. Keyed by the request flag so the projection loop below is a
 *  filter over this table rather than a chain of `if`s — adding a layer means
 *  adding a row, and the webview's stroke styles key off the same names. */
const REQUESTED_VECTOR_LAYERS: ReadonlyArray<{
  flag: keyof Pick<OverlayRequest, "coastlines" | "borders" | "lakes" | "rivers">;
  name: string;
  asset: VectorLayer;
}> = [
  { flag: "coastlines", name: "coastline", asset: "coastline" },
  { flag: "borders", name: "borders", asset: "borders" },
  { flag: "lakes", name: "lakes", asset: "lakes" },
  { flag: "rivers", name: "rivers", asset: "rivers" },
];

/** One projected overlay layer in the `overlayReady` payload — pixel-space
 *  runs ready for the webview to stroke. */
export interface OverlayLayerPayload {
  name: string;
  xy: Float64Array;
  segLengths: Uint32Array;
}

/**
 * Compose the `gridReady` payload posted to the render panel's webview.
 *
 * napi hands back `rendered.rgba` as a `Uint8Array` since #1073; it was a
 * Node `Buffer`, whose `constructor.name === "Buffer"`. VS Code's webview
 * serializer (`extHostWebviewMessaging.ts::getTypedArrayType`) only
 * recognizes the standard TypedArray constructor names (`Uint8Array`,
 * `Float64Array`, …) and silently falls back to default JSON for anything
 * else — `Buffer.prototype.toJSON` emits `{type:"Buffer", data:[…]}`, which
 * the webview script then fails to blit (`new ImageData` throws on length 0).
 *
 * The payload is still wrapped as a plain `Uint8Array` view, so a caller that
 * hands in a `Buffer` (a test, a future host) cannot reintroduce that. Pinned
 * by `render.test.ts`.
 */
/** `options`, drawn on the first map in place of the source view when the
 *  field's cells as stored are no picture of it: a list of cells, such as an
 *  ICON field placed by its CLAT and CLON, whose source view Rust refuses
 *  (`supports.sourceView` is `false`, #2083). Such a field reprojects: where
 *  it does not, the source view is all there is. Any other request is
 *  returned as it is. */
export function onAMapWhereNeeded(
  options: RenderOptions,
  supports: GridSupport | null | undefined,
  reprojectable: boolean,
): RenderOptions {
  // The picker's own test of whether the source view is offered (#2134).
  return options.projection === "source" && !offersSourceView(reprojectable, supports?.sourceView)
    ? { ...options, projection: "equirectangular" }
    : options;
}

/** The closed set of projection strings the picker can emit and the Rust
 *  side accepts. Pinned by `resolveRerenderOptions` so adding a target to
 *  the picker without listing it here can't silently snap back to `source`. */
const PROJECTIONS: ReadonlyArray<RenderOptions["projection"]> = [
  "source",
  "equirectangular",
  "web_mercator",
  "orthographic",
  "polar_stereographic",
  "mollweide",
  "robinson",
  "equal_earth",
];

/**
 * Resolve a `rerenderRequest` message from the webview into validated
 * `RenderOptions`. Webview-controlled enum strings are clamped to the closed
 * set the Rust side accepts: an unknown/typo'd `projection` or `resampling`
 * silently snaps to its default (`source` / `nearest`) rather than
 * round-tripping a value `ResolvedOptions::parse` would reject with an error
 * popup. `projectionPreset`, the free-form `centerLat`/`centerLon`, and the
 * manual lat/lon extent pass through untouched — native validates them, falls
 * back to its own defaults on a partial/inverted box, and refuses an unknown preset.
 *
 * Pinned by `render.test.ts`: every projection the picker offers must survive
 * this clamp. The original two-value clamp here (source/equirectangular) was
 * the #71 regression where the new targets and presets silently did nothing.
 */
/** The colormap registry, straight from Rust, followed by any imported color
 *  tables (#236). Empty when the native binding is unavailable, which leaves
 *  the panel with no colormap picker rather than a picker offering names the
 *  renderer doesn't have. */
function colormapRegistry(): PickerColormap[] {
  const native = loadNative();
  return native ? [...native.colormaps(), ...importedPickerColormaps()] : [];
}

/** The colormap names the Rust side accepts, read once from the registry.
 *  Derived from the registry rather than hardcoded, so adding a colormap in
 *  Rust needs no matching edit here and the clamp below can't fall behind it. */
let knownColormapNames: ReadonlySet<string> | undefined;
function knownColormaps(): ReadonlySet<string> {
  if (!knownColormapNames) {
    const native = loadNative();
    knownColormapNames = new Set(native ? native.colormaps().map((c) => c.name) : []);
  }
  return knownColormapNames;
}

/** The field-combine op vocabulary, straight from Rust (#342). Empty when the
 *  native binding is unavailable, which leaves the Compare row with no
 *  operations rather than offering ops the renderer can't run. */
function combineOpRegistry(): CombineOpInfo[] {
  const native = loadNative();
  return native ? native.combineOps() : [];
}

/** The combine-op tags the Rust side accepts, read once from the registry.
 *  Derived rather than hardcoded, so adding an op in Rust needs no matching
 *  edit here and the picker can't offer a tag validation would reject. */
let knownCombineOpTags: ReadonlySet<string> | undefined;
function knownCombineOps(): ReadonlySet<string> {
  if (!knownCombineOpTags) {
    knownCombineOpTags = new Set(combineOpRegistry().map((o) => o.value));
  }
  return knownCombineOpTags;
}

/** A validated GRIB difference-map request: combine field A (the panel's
 *  message) with message B under `op`. */
export interface GribCompare {
  op: CombineOp;
  messageIndexB: number;
}

/** Validate a webview `compare` rider into a {@link GribCompare}, or `undefined`
 *  for "no comparison" — an absent rider, an unknown op, or a non-integer index.
 *  Same clamp philosophy as {@link resolveRerenderOptions}: a bad value falls
 *  back to a plain single-field render rather than round-tripping an error. The
 *  accepted ops come from {@link knownCombineOps} (the Rust registry), so the
 *  picker and this gate can't disagree. */
export function resolveGribCompare(m: unknown): GribCompare | undefined {
  const c = (m as { compare?: { op?: unknown; messageIndexB?: unknown } })?.compare;
  if (!c || typeof c.op !== "string" || !knownCombineOps().has(c.op)) return undefined;
  const b = c.messageIndexB;
  if (typeof b !== "number" || !Number.isInteger(b) || b < 0) return undefined;
  return { op: c.op as CombineOp, messageIndexB: b };
}

/** A validated NetCDF difference-map request: combine field A (the panel's
 *  slice) with `variableIndexB` at `sliceIndicesB` under `op`. The common case
 *  is the same variable at a different slice — two time steps or levels. */
export interface NetcdfCompare {
  op: CombineOp;
  variableIndexB: number;
  sliceIndicesB: number[];
}

/** Validate a webview `compare` rider into a {@link NetcdfCompare}, or
 *  `undefined` for "no comparison". Same fall-back-to-single-render philosophy
 *  as {@link resolveGribCompare}; the indices must be a non-negative integer
 *  array (native re-validates them against the variable's shape). */
export function resolveNetcdfCompare(m: unknown): NetcdfCompare | undefined {
  const c = (
    m as { compare?: { op?: unknown; variableIndexB?: unknown; sliceIndicesB?: unknown } }
  )?.compare;
  if (!c || typeof c.op !== "string" || !knownCombineOps().has(c.op)) return undefined;
  const vb = c.variableIndexB;
  if (typeof vb !== "number" || !Number.isInteger(vb) || vb < 0) return undefined;
  const idx = c.sliceIndicesB;
  if (
    !Array.isArray(idx) ||
    !idx.every((n) => typeof n === "number" && Number.isInteger(n) && n >= 0)
  ) {
    return undefined;
  }
  return { op: c.op as CombineOp, variableIndexB: vb, sliceIndicesB: idx as number[] };
}

/** {@link defaultVectorPair} over a NetCDF or Zarr file's variables, for the
 *  map of `spec` (#1048): the variables {@link heldWith} can hold on its
 *  slice. Whether those are on its grid is not asked here; a pair that is not
 *  is refused when its arrows are asked for. */
export function defaultSlicePair(
  handle: Pick<Handle, "vectorPairing" | "vectorMismatch">,
  variables: VariableInfo[],
  spec: SliceSpec,
): VectorPairSearch {
  const shown = variables.find((v) => v.index === spec.variableIndex);
  if (!shown) return { capped: false };
  return defaultVectorPair(
    handle,
    shown,
    variables.filter((v) => v.dims.length >= 2),
    (v) => typeof heldWith(variables, spec, v.index) !== "string",
    variableCandidate,
  );
}

/** Whether two messages are on the same grid, as `defaultVectorPair` and the
 *  Vectors row (#1856) both ask. */
export function sameGrid(a: Pick<MessageListing, "grid">, b: Pick<MessageListing, "grid">): boolean {
  return JSON.stringify(a.grid ?? null) === JSON.stringify(b.grid ?? null);
}

/** The fields of a slice panel's data that say where its Vectors row starts
 *  (#1048), from {@link defaultSlicePair}. */
function slicePairOf(
  handle: Pick<Handle, "vectorPairing" | "vectorMismatch">,
  variables: VariableInfo[],
  spec: SliceSpec,
): Pick<SlicePanelData, "vectorPair" | "vectorPairCapped"> {
  const search = defaultSlicePair(handle, variables, spec);
  return { vectorPair: search.pair ?? null, ...(search.capped ? { vectorPairCapped: true } : {}) };
}

/** How many pairs the last part of {@link defaultVectorPair}'s search, every
 *  ordered pair, asks Rust about before it stops looking. A file of hundreds
 *  of messages on one grid and no u/v pair among them would otherwise ask
 *  about every ordered pair each time the page is written. */
export const VECTOR_PAIR_SEARCH = 4096;

/** How far apart in file order {@link defaultVectorPair} first looks for a
 *  field's partner. GRIB files put a v right after its u (GFS, HRRR, ECMWF),
 *  so a pair is found in one pass over a file of any size. */
export const VECTOR_PAIR_NEIGHBORS = 4;

/** What {@link defaultVectorPair} found: the pair, if any, and whether it
 *  stopped at {@link VECTOR_PAIR_SEARCH} before it had asked about every
 *  pair, which the Vectors row says (#1048). */
export interface VectorPairSearch {
  pair?: { u: number; v: number };
  capped: boolean;
}

/** A level as {@link defaultVectorPair} ranks it (#2251), read from a GRIB
 *  message's fingerprint. `kind` is `ground` for the ground or water surface
 *  and mean sea level, `height` for a height above ground in meters, and
 *  `other` for every other level and every layer. `type` names the level's
 *  type so two levels of one type compare by `value`: `pressure` (pascals in
 *  both editions), `height` (meters), or the edition and its code. `value` is
 *  `null` when the message codes it missing, states a layer, or is a GRIB1
 *  level type whose octets 11 and 12 are not one value. */
export interface VectorLevel {
  kind: "ground" | "height" | "other";
  type: string;
  value: number | null;
}

/** What {@link defaultVectorPair} ranks a field by (#2251). `wind` is whether
 *  it is a wind ({@link isWind}). `validAt` is when it is
 *  valid, in milliseconds since 1970: its instant, or the end of the window
 *  a statistic covers; `null` when the field does not say. `level` is
 *  `null` for a field whose level is not read here (a NetCDF or Zarr
 *  variable, held at the map's slice). */
export interface VectorCandidate {
  wind: boolean;
  validAt: number | null;
  level: VectorLevel | null;
}

/** Whether a field named `name` in `units` is a wind (#2251), so the
 *  Vectors row prefers a pair of them to other u/v pairs, such as the
 *  momentum flux (`Momentum flux, u-component`, N m⁻²) GFS writes beside its
 *  winds. Rust reads two names as a u/v pair by their direction words
 *  (`fieldglass_core::vector_pair`); this reads the same name, a GRIB
 *  parameter's table name or a CF `standard_name`, for the word `wind`, and
 *  its units for a speed, so a wind stress or a wind tendency is not one.
 *  Units left unstated do not count against it. A wind speed is a wind too,
 *  and no component, so Rust pairs it with nothing. */
export function isWind(name: string | null | undefined, units: string | null | undefined): boolean {
  if (!name) return false;
  const words = name.toLowerCase().split(/[^\p{L}\p{N}]+/u);
  if (!words.includes("wind")) return false;
  return units == null || units.trim() === "" || isSpeedUnit(units);
}

/** Whether `units` is a speed, in any of the spellings GRIB tables and CF
 *  files use: `m/s`, `m s-1`, `m s**-1`, `m s⁻¹`, `km/h`, `knots`. */
function isSpeedUnit(units: string): boolean {
  const u = units
    .toLowerCase()
    .replace(/[\s.·]/g, "")
    .replace(/\*\*|\^/g, "")
    .replace(/⁻¹/g, "-1");
  return /^(m|km|cm|mm|ft|mi)(\/s|s-1|\/h|h-1|\/hr|hr-1)$/.test(u) || /^(knots?|kts?|kn|mph)$/.test(u);
}

/** Seconds in a GRIB2 forecast time unit (Code Table 4.4) or a GRIB1 one
 *  (Code Table 4), by code: the units of a fixed length. */
const GRIB2_TIME_UNIT_SECONDS: Record<number, number> = { 0: 60, 1: 3600, 2: 86400, 10: 10800, 11: 21600, 12: 43200, 13: 1 };
const GRIB1_TIME_UNIT_SECONDS: Record<number, number> = { 0: 60, 1: 3600, 2: 86400, 10: 10800, 11: 21600, 12: 43200, 254: 1 };

/** GRIB1 level types (Code Table 3) whose octets 11 and 12 are one value. */
const GRIB1_ONE_VALUE_LEVELS = new Set([100, 103, 105, 107, 109, 111, 113, 115, 117, 119, 125, 160]);

/** When message `m` is valid, in milliseconds since 1970 (#2251): the end of
 *  the window a statistic covers, else its reference time plus its lead.
 *  `null` when it does not say. */
function messageValidAt(m: Pick<MessageListing, "referenceTime" | "forecastHours" | "fingerprint">): number | null {
  const reference = Date.parse(m.referenceTime);
  if (Number.isNaN(reference)) return null;
  const fp = m.fingerprint;
  const lead = (value: number | null, seconds: number | undefined): number | null =>
    value != null && seconds !== undefined ? reference + value * seconds * 1000 : null;
  const hours = m.forecastHours != null ? reference + m.forecastHours * 3_600_000 : null;
  if (fp.edition === "grib2") {
    // An end that does not parse (one coded missing) falls back to the
    // forecast time, as a field at an instant has.
    const end = fp.rangeEnd != null ? Date.parse(fp.rangeEnd) : NaN;
    if (!Number.isNaN(end)) return end;
    return fp.forecastTimeUnit != null
      ? (lead(fp.forecastTime, GRIB2_TIME_UNIT_SECONDS[fp.forecastTimeUnit]) ?? hours)
      : hours;
  }
  const unit = GRIB1_TIME_UNIT_SECONDS[fp.timeUnit];
  // A product over P1 to P2 (Code Table 5: 2 to 5) is valid at P2's end.
  if (fp.timeRange >= 2 && fp.timeRange <= 5) return lead(fp.p2, unit) ?? hours;
  if (fp.timeRange === 0 || fp.timeRange === 1) return lead(fp.p1, unit) ?? hours;
  return hours;
}

/** Message `m`'s level as {@link VectorLevel} reads it. */
function messageLevel(m: Pick<MessageListing, "fingerprint">): VectorLevel | null {
  const fp = m.fingerprint;
  if (fp.edition === "grib2") {
    const first = fp.firstSurface;
    if (!first || first.surfaceType === 255) return null;
    const t = first.surfaceType;
    const layer = fp.secondSurface != null && fp.secondSurface.surfaceType !== 255;
    const value =
      first.scaledValue != null && first.scaleFactor != null ? first.scaledValue / 10 ** first.scaleFactor : null;
    if (layer) return { kind: "other", type: `grib2:${t}-${fp.secondSurface!.surfaceType}`, value: null };
    // Code Table 4.5: 1 the ground or water surface, 101 mean sea level,
    // 103 a height above ground in meters, 100 an isobaric surface in Pa.
    if (t === 1 || t === 101) return { kind: "ground", type: `grib2:${t}`, value: null };
    if (t === 103) return { kind: "height", type: "height", value };
    if (t === 100) return { kind: "other", type: "pressure", value };
    return { kind: "other", type: `grib2:${t}`, value };
  }
  const t = fp.levelType;
  if (t === 255) return null;
  const value = GRIB1_ONE_VALUE_LEVELS.has(t) ? fp.levelOctets[0] * 256 + fp.levelOctets[1] : null;
  // Code Table 3: 1 the ground or water surface, 102 mean sea level, 105 a
  // height above ground in meters, 100 an isobaric surface in hPa.
  if (t === 1 || t === 102) return { kind: "ground", type: `grib1:${t}`, value: null };
  if (t === 105) return { kind: "height", type: "height", value };
  if (t === 100) return { kind: "other", type: "pressure", value: value === null ? null : value * 100 };
  return { kind: "other", type: `grib1:${t}`, value };
}

/** {@link VectorCandidate} for a GRIB message. */
export function messageCandidate(
  m: Pick<MessageListing, "parameter" | "units" | "referenceTime" | "forecastHours" | "fingerprint">,
): VectorCandidate {
  return { wind: isWind(m.parameter, m.units), validAt: messageValidAt(m), level: messageLevel(m) };
}

/** {@link VectorCandidate} for a NetCDF or Zarr variable: whether its CF
 *  `standard_name` names a wind. Its time and level are the map's slice. */
export function variableCandidate(v: Pick<VariableInfo, "standardName" | "units">): VectorCandidate {
  return { wind: isWind(v.standardName, v.units), validAt: null, level: null };
}

/** Whether a map at `level` is at the ground for {@link defaultVectorPair}:
 *  the ground or water surface, mean sea level, or 10 m above ground or
 *  less, such as a 2 m temperature. */
function atGround(level: VectorLevel | null): boolean {
  return level !== null && (level.kind === "ground" || (level.kind === "height" && level.value !== null && level.value <= 10));
}

/** Where a field at `level` ranks among the heights above ground: 10 m first,
 *  then the lowest. */
function heightRank(level: VectorLevel): [number, number] {
  return [level.value === 10 ? 0 : 1, level.value!];
}

/** Whether rank `a` comes before rank `b`, element by element. */
function ranksBefore(a: readonly number[], b: readonly number[]): boolean {
  const [x, ...restA] = a;
  const [y, ...restB] = b;
  if (x === undefined || y === undefined) return false;
  return x !== y ? x < y : ranksBefore(restA, restB);
}

/** The u/v pair the Vectors row starts on for the map of `shown` (#1843,
 *  #1048): two of `fields` whose parameters Rust reads as a u and its v in
 *  that order (`vectorPairing` is `recognized`), on `shown`'s grid, and at the
 *  same level, time, run, ensemble member and kind of ensemble field
 *  (`vectorMismatch` says nothing). `onGridOf` says which fields share a
 *  grid: a message's listed grid, or for a variable whether it is held on the
 *  map's slice. `candidate` says what a field is ranked by.
 *
 *  Looked for in this order, the first two passes in time linear in the file:
 *  `shown` as the u against every other field, then as the v, as the arrows'
 *  u was always the map's own before it could be picked. When `shown` is
 *  neither (#2198), the search runs over the winds ({@link isWind}) first,
 *  and over every field only when it finds no wind pair (#2251), so a wind
 *  at another time beats a momentum flux at the map's. Each of the two runs
 *  these steps, and the first step that finds a pair wins. The run over the
 *  winds asks at most half of `budget` in all, so the run over every field
 *  keeps the rest:
 *
 *  1. each field against the {@link VECTOR_PAIR_NEIGHBORS} after it in file
 *     order, which is where a GRIB file puts a v, among the fields at the
 *     map's time, run, member and level;
 *  2. the same among the fields at its time, run and member;
 *  3. every ordered pair of those (the level's first), which asks at most
 *     half of `budget`, so that a large file's search still reaches step 4;
 *  4. a pair at another time than the map's, which the Vectors row says
 *     beside it (a map of a statistic over a window, such as a 0-3h maximum,
 *     has no wind at its time): the neighbors among all the fields, then
 *     every other ordered pair, which stops after the rest of `budget` asks
 *     and says so in `capped`.
 *
 *  Within a step the pairs are ranked (#2251), and file order only breaks a
 *  tie. The rank, first to last:
 *
 *  - the map's ensemble member and kind of ensemble field before another's;
 *  - the map's valid time first (for a statistic over a window, the window's
 *    end, so winds at +24h beside an 18-24h maximum), then the nearest valid
 *    time, the earlier of two as near; a field that states no time last. A
 *    map that states no time (a NetCDF or Zarr slice) ranks none first;
 *  - the map's level first. A map at the ground (the surface, mean sea level,
 *    or 10 m above ground or less, such as a 2 m temperature) then takes 10 m
 *    above ground, then the lowest height above ground. Any other map takes
 *    the nearest level of its own type (850 hPa beside 700 hPa before 500
 *    hPa), then 10 m and the lowest height as a map at the ground does. Any
 *    other level comes last.
 *
 *  A neighbor step asks about every neighbor pair that could rank above the
 *  best it has, and stops early only at a pair nothing can beat; the
 *  every-pair steps ask about the fields in rank order and take the first
 *  pair, except that step 4 asks about the fields at the map's time last,
 *  as step 3 has asked about them. No pair (`pair` left out) when there is none, when the search
 *  stopped, or when the handle cannot say; the row then starts on `shown` and
 *  another field. */
export function defaultVectorPair<F extends { index: number }>(
  handle: Pick<Handle, "vectorPairing" | "vectorMismatch">,
  shown: F,
  fields: F[],
  onGridOf: (f: F) => boolean,
  candidate: (f: F) => VectorCandidate,
  budget = VECTOR_PAIR_SEARCH,
): VectorPairSearch {
  const onGrid = fields.filter((f) => f.index !== shown.index && onGridOf(f));
  const tried = new Set<string>();
  const pairs = (u: F, v: F): boolean => {
    const key = `${u.index} ${v.index}`;
    if (u.index === v.index || tried.has(key)) return false;
    tried.add(key);
    if (handle.vectorPairing(u.index, v.index) !== "recognized") return false;
    const mismatch: VectorMismatch = handle.vectorMismatch(u.index, v.index);
    return Object.values(mismatch).every((said) => said == null);
  };
  const found = (u: F, v: F): VectorPairSearch => ({ pair: { u: u.index, v: v.index }, capped: false });
  try {
    // A pair with the map as one of the two agrees with the map already.
    for (const v of onGrid) if (pairs(shown, v)) return found(shown, v);
    for (const u of onGrid) if (pairs(u, shown)) return found(u, shown);
    // Otherwise the pair is on the map's time, run and member (#2198), and
    // among those at the map's level when the file has one.
    const moment: F[] = [];
    const level: F[] = [];
    const map = candidate(shown);
    const ground = atGround(map.level);
    // Each field's rank against the map (#2251), as the doc above states it:
    // product, time (three), level (three).
    const ranks = new Map<number, number[]>();
    const winds = new Set<number>();
    for (const f of onGrid) {
      const c = candidate(f);
      if (c.wind) winds.add(f.index);
      let m: VectorMismatch | null;
      try {
        m = handle.vectorMismatch(shown.index, f.index);
      } catch {
        // A field it cannot compare with the map is not at the map's time.
        m = null;
      }
      const product = m === null || m.ensemble != null || m.derivedForecast != null ? 1 : 0;
      let time: number[];
      if (map.validAt === null) time = [0, 0, 0];
      else if (c.validAt === null) time = [2, 0, 0];
      else {
        const apart = c.validAt - map.validAt;
        time = apart === 0 ? [0, 0, 0] : [1, Math.abs(apart), apart > 0 ? 1 : 0];
      }
      let at: number[];
      const cl = c.level;
      if (m !== null && m.level == null) at = [0, 0, 0];
      else if (cl?.kind === "height" && cl.value !== null && ground) at = [1, ...heightRank(cl)];
      else if (
        !ground && cl !== null && map.level !== null && cl.type === map.level.type &&
        cl.value !== null && map.level.value !== null
      ) at = [1, Math.abs(cl.value - map.level.value), 0];
      else if (cl?.kind === "height" && cl.value !== null) at = [2, ...heightRank(cl)];
      else at = [3, 0, 0];
      ranks.set(f.index, [product, ...time, ...at]);
      if (m === null) continue;
      const { level: apart, ...rest } = m;
      if (!Object.values(rest).every((said) => said == null)) continue;
      moment.push(f);
      if (apart == null) level.push(f);
    }
    const rankOf = (f: F): number[] => ranks.get(f.index)!;
    // A rank nothing beats: the map's member, time and level.
    const best = [0, 0, 0, 0, 0, 0, 0];
    // Each field against the few after it, in file order: every pair that
    // could rank above the best so far, stopping early at one nothing beats.
    const neighbors = (tier: F[]): VectorPairSearch | undefined => {
      let top: { u: F; v: F; rank: number[] } | undefined;
      for (const [i, a] of tier.entries()) {
        for (const b of tier.slice(i + 1, i + 1 + VECTOR_PAIR_NEIGHBORS)) {
          const rank = ranksBefore(rankOf(b), rankOf(a)) ? rankOf(b) : rankOf(a);
          if (top && !ranksBefore(rank, top.rank)) continue;
          const pair = pairs(a, b) ? { u: a, v: b } : pairs(b, a) ? { u: b, v: a } : undefined;
          if (!pair) continue;
          top = { ...pair, rank };
          if (!ranksBefore(best, rank)) return found(pair.u, pair.v);
        }
      }
      return top && found(top.u, top.v);
    };
    // Every ordered pair, its u in rank order (a pair's v is at its u's level
    // and time, so the pair ranks as its u), and the first found. The fields
    // in `later` go last as u: step 4 puts those at the map's time there,
    // which step 3 has asked about already, so its budget reaches the
    // fields at other times before them.
    let asked = 0;
    const scan = (tier: F[], limit: number, later?: ReadonlySet<number>): VectorPairSearch | undefined => {
      const key = (f: F) => [later?.has(f.index) ? 1 : 0, ...rankOf(f)];
      const ordered = [...tier].sort((a, b) => (ranksBefore(key(a), key(b)) ? -1 : ranksBefore(key(b), key(a)) ? 1 : 0));
      for (const u of ordered) {
        for (const v of tier) {
          if (u.index === v.index || tried.has(`${u.index} ${v.index}`)) continue;
          if (asked >= limit) return { capped: true };
          asked++;
          if (pairs(u, v)) return found(u, v);
        }
      }
      return undefined;
    };
    const half = Math.floor(budget / 2);
    const inMoment = new Set(moment.map((f) => f.index));
    // The four steps over the fields `keep` keeps, which ask until `asked`
    // reaches `limit` in all.
    const steps = (keep: (f: F) => boolean, limit: number): VectorPairSearch | undefined => {
      const [atLevel, atTime, any] = [level.filter(keep), moment.filter(keep), onGrid.filter(keep)];
      const early = neighbors(atLevel) ?? neighbors(atTime);
      if (early) return early;
      const inTime = scan(atLevel, Math.min(half, limit)) ?? scan(atTime, Math.min(half, limit));
      if (inTime && !inTime.capped) return inTime;
      return neighbors(any) ?? scan(any, limit, inMoment);
    };
    // The winds first (#2251), then every field. The budget is the search's,
    // across both, and the winds ask at most half of it, so that many winds
    // that pair with nothing (a wind speed at every level) leave the search
    // over every field the rest.
    const wind = steps((f) => winds.has(f.index), half);
    if (wind?.pair) return wind;
    const every = steps(() => true, budget);
    if (every?.pair) return every;
    return { capped: Boolean(every?.capped || wind?.capped) };
  } catch {
    // A handle that no longer holds the field: no pair from it.
    return { capped: false };
  }
}

/** {@link defaultVectorPair} over a GRIB file's messages, for the map of
 *  `shown`: the messages on its listed grid. */
export function defaultMessagePair(
  handle: Pick<Handle, "vectorPairing" | "vectorMismatch">,
  shown: Pick<MessageListing, "index" | "grid" | "parameter" | "units" | "referenceTime" | "forecastHours" | "fingerprint">,
  messages: Array<Pick<MessageListing, "index" | "grid" | "parameter" | "units" | "referenceTime" | "forecastHours" | "fingerprint">>,
): VectorPairSearch {
  return defaultVectorPair(handle, shown, messages, (m) => sameGrid(m, shown), messageCandidate);
}

/** Where a slice panel holds variable `index` to draw it beside the map of
 *  `spec` (#1048): on the map's own two axes and, on every other axis, at the
 *  position the map is held at, each found by name. A string says why it
 *  cannot be: it lacks one of the map's axes, or has an axis the map has
 *  not, or one of another length. Not whether the two are on one grid, which
 *  Rust's alignment check answers from their placements. */
export function heldWith(variables: VariableInfo[], spec: SliceSpec, index: number): SliceRequest | string {
  const map = variables.find((v) => v.index === spec.variableIndex);
  const other = variables.find((v) => v.index === index);
  if (!map || !other) return `variable #${index} is not in the file`;
  const y = map.dims.find((_, k) => k === spec.yDim)?.name;
  const x = map.dims.find((_, k) => k === spec.xDim)?.name;
  const sliceIndices: number[] = [];
  let yDim = -1;
  let xDim = -1;
  for (const [i, d] of other.dims.entries()) {
    const at = map.dims.findIndex((m) => m.name === d.name);
    const there = map.dims.find((_, k) => k === at);
    if (!there) {
      return `${other.name} is not held on the map's slice: it has the axis ${d.name}, which ${map.name} has not`;
    }
    if (there.length !== d.length) {
      return `${other.name} is not held on the map's slice: its axis ${d.name} has ${counted(d.length, "point")}, and ${map.name}'s ${there.length}`;
    }
    if (d.name === y) yDim = i;
    if (d.name === x) xDim = i;
    sliceIndices.push(spec.sliceIndices.find((_, k) => k === at) ?? 0);
  }
  if (yDim < 0 || xDim < 0) {
    return `${other.name} is not held on the map's slice: it lacks the axis ${yDim < 0 ? y : x}`;
  }
  return { variable: other.index, yDim, xDim, selection: selectionOf(other, [yDim, xDim], sliceIndices) };
}

/** A concise picker label for a GRIB message: index, parameter, level,
 *  forecast, and ensemble member or derived forecast, e.g.
 *  `#3 · TMP · 500 (hPa) · +6h · member 7` or
 *  `#3 · VGRD · 2 · +0h · Spread of all members`. */
export function gribFieldLabel(
  m: Pick<MessageListing, "index" | "abbreviation" | "parameter" | "level" | "forecast" | "ensembleMember">
    & Pick<MessageInfo, "derivedForecast">,
): string {
  // A field the message does not state is `null` (#775) and is left out. Two
  // members of one field differ only in the member (#1395), and an ensemble's
  // mean and spread only in the derived forecast (#1850).
  const parts = [
    `#${m.index}`,
    m.abbreviation || m.parameter,
    m.level,
    m.forecast,
    memberLabel(m),
    derivedLabel(m),
  ].filter((s) => !!s);
  return parts.join(" · ");
}

/** A color range end as the panel sent it. A message carries no NaN, so an
 *  entry the min or max field could not parse arrives as `null`: it goes to
 *  Rust as NaN, which refuses it as not finite, rather than being taken for a
 *  blank end that comes from the data (#1341). This `null` means "could not be
 *  parsed", the opposite of the DTO's `null` (`None`, take the end from the
 *  data), so webview options must not be passed on as the DTO as they stand. */
function typedRangeEnd(v: unknown): number | undefined {
  if (v === null) return Number.NaN;
  return typeof v === "number" ? v : undefined;
}

/** The orientation a panel asked for. A picture kept from before #1075 says
 *  `flipY: true` where a page now says `orientation: "flipped"`, and reopens
 *  as it was drawn rather than north up; an `orientation` present wins. */
function requestedOrientation(m: Partial<RenderOptions> & { flipY?: unknown }): RenderOptions["orientation"] {
  if (m.orientation !== undefined) return m.orientation === "flipped" ? "flipped" : "north_up";
  return m.flipY === true ? "flipped" : "north_up";
}

export function resolveRerenderOptions(m: Partial<RenderOptions> & { flipY?: unknown }): RenderOptions {
  const projection: RenderOptions["projection"] =
    m.projection !== undefined && PROJECTIONS.includes(m.projection)
      ? m.projection
      : "source";
  const resampling: RenderOptions["resampling"] =
    m.resampling === "bilinear" ? "bilinear" : "nearest";
  // An unknown colormap drops to `undefined` — the native default (viridis) —
  // rather than round-tripping a name Rust would reject with an error popup.
  // Same clamp as the projection, for the same reason. An imported color table
  // is not a name Rust knows: it is sent as the table it compiled to (#236).
  const named =
    m.colormap !== undefined && knownColormaps().has(m.colormap) ? m.colormap : undefined;
  const imported =
    named === undefined && m.colormap !== undefined ? importedColorTable(m.colormap) : undefined;
  const colormapTable = imported?.table;
  // Only "log10" turns log scaling on; anything else (including a typo) drops to
  // the native default of linear rather than round-tripping a value Rust would
  // reject. Same clamp shape as the colormap above.
  const scaleMode = m.scaleMode === "log10" ? "log10" : undefined;
  return {
    projection,
    projectionPreset: m.projectionPreset,
    centerLat: m.centerLat,
    centerLon: m.centerLon,
    resampling,
    orientation: requestedOrientation(m),
    rangeMin: typedRangeEnd(m.rangeMin),
    rangeMax: typedRangeEnd(m.rangeMax),
    boundsLatMin: m.boundsLatMin,
    boundsLatMax: m.boundsLatMax,
    boundsLonMin: m.boundsLonMin,
    boundsLonMax: m.boundsLonMax,
    colormap: named,
    colormapTable,
    reverseColormap: !!m.reverseColormap,
    scaleMode,
  };
}

/** What Rust's default-palette rule reads of a GRIB message (#1972): its
 *  units, parameter name and fingerprint, passed as listed, and the Compare
 *  op it is drawn with. Rust reads the fingerprint's product-template and
 *  time-range codes itself, so a spread of a direction is no direction. */
export function gribPaletteSubject(
  m: Pick<MessageListing, "units" | "parameter" | "fingerprint">,
  compare: { op: CombineOp } | undefined,
): PaletteSubject {
  return {
    units: m.units,
    parameter: m.parameter,
    fingerprint: m.fingerprint,
    combineOp: compare?.op ?? null,
  };
}

/** {@link gribPaletteSubject} for a variable: its units, CF
 *  `standard_name`, `long_name` (read when it has no standard name), valid
 *  range (a direction over -180 to 180 is drawn over it) and CF
 *  `cell_methods` (a standard deviation of a direction is no direction). */
export function slicePaletteSubject(
  v: Pick<VariableInfo, "units" | "standardName" | "longName" | "validRange" | "cellMethods">,
  compare: { op: CombineOp } | undefined,
): PaletteSubject {
  return {
    units: v.units,
    standardName: v.standardName,
    longName: v.longName,
    validRange: v.validRange,
    cellMethods: v.cellMethods,
    combineOp: compare?.op ?? null,
  };
}

export function buildGridReadyMessage(
  rendered: RenderedGrid,
  meta: Pick<PanelField, "index" | "parameter" | "units" | "wholeNumbers">
    & Partial<Pick<PanelField, "level" | "levelType" | "levelLabel">>,
  options: RenderOptions,
  // What the panel draws from: a GRIB message or a variable, and the file or
  // store's name, for the heading and the PNG name (#1038).
  source: PanelSource,
  // The dimensions a slice holds, which the PNG name states (#1112); none
  // for a GRIB message.
  slice: ReadonlyArray<SliceNotePart> = [],
): GridReadyMessage {
  const rgbaView = new Uint8Array(
    rendered.rgba.buffer,
    rendered.rgba.byteOffset,
    rendered.rgba.byteLength,
  );
  return {
    type: "gridReady",
    messageIndex: meta.index,
    rgba: rgbaView,
    width: rendered.width,
    height: rendered.height,
    usedMin: rendered.usedMin,
    usedMax: rendered.usedMax,
    range: rendered.range,
    maskedPixels: rendered.maskedPixels,
    nonPositivePixels: rendered.nonPositivePixels,
    usedLatMin: rendered.usedLatMin,
    usedLatMax: rendered.usedLatMax,
    usedLonMin: rendered.usedLonMin,
    usedLonMax: rendered.usedLonMax,
    projectionSummary: displayProjectionSummary(rendered.projectionSummary),
    options,
    titleLine: composeTitleLine(meta, source.kind),
    parameterUnits: meta.units ?? "",
    wholeNumbers: meta.wholeNumbers === true,
    defaultPngName: composeDefaultPngName(meta, source, slice),
    truncationNote: composeTruncationNote(rendered),
    summary: rendered.summary,
    summaryUnits: meta.units ?? "",
  };
}

/** Reads one variable's axis values for {@link heldSliceParts}: `null` for an
 *  axis the handle cannot give values for, which is then named by index. */
function axisReader(handle: Handle, variableIndex: number): (dim: number) => AxisValues | null {
  return (dim) => {
    try {
      return axisShown(handle.axisValues(variableIndex, dim));
    } catch {
      return null;
    }
  };
}

/** An axis as the panel reads it, with every reason the engine gives not to
 *  date it in `notDated` (#1645). A `calendar` that is a number gets no
 *  `notDated` (as in 0.6.1) and is handed over as no calendar, which the
 *  panel would date on the standard calendar. Its note is
 *  `calendarNotDated`, which is `notDated` with that calendar counted, so it
 *  stands in its place: the time is shown as a number, and the stepper says
 *  why. */
export function axisNotDated(axis: AxisValues): AxisValues {
  return axis && axis.calendarNotDated ? { ...axis, notDated: axis.calendarNotDated } : axis;
}

/** {@link axisNotDated} for a line's axis: `coordinateCalendarNotDated` in
 *  place of `coordinateNotDated`, so the line plot labels the axis with
 *  numbers (#1645). */
export function lineNotDated(line: LineResult): LineResult {
  return line && line.coordinateCalendarNotDated
    ? { ...line, coordinateNotDated: line.coordinateCalendarNotDated }
    : line;
}

/** An axis's coordinates and unit as the panel shows them: an air pressure
 *  Rust marks as stated in pascals (`Vertical.pascals`) in hectopascals
 *  (#2422), anything else as the file states it. For display only: the
 *  values and `units` Rust answers, the file's Details and the data itself
 *  are unchanged. */
function inHectopascals<T>(
  axis: T,
  vertical: AxisValues["vertical"] | undefined,
  coordinates: number[] | null,
  relabel: (hpa: number[]) => Partial<T>,
): T {
  if (!vertical?.pascals || !coordinates) return axis;
  return { ...axis, ...relabel(coordinates.map((c) => c / 100)) };
}

/** {@link axisNotDated}, and {@link inHectopascals}: an axis as the panel
 *  reads it. */
export function axisShown(axis: AxisValues): AxisValues {
  const noted = axisNotDated(axis);
  return inHectopascals(noted, noted?.vertical, noted?.coordinates ?? null, (coordinates) => ({ coordinates, units: "hPa" }));
}

/** {@link axisShown} for a line's axis. */
export function lineShown(line: LineResult): LineResult {
  const noted = lineNotDated(line);
  return inHectopascals(noted, noted?.coordinateVertical, noted?.coordinates ?? null, (coordinates) => ({
    coordinates,
    coordinateUnits: "hPa",
  }));
}

/** The default export name of a slice, PNG or CSV (#1039, #1112): the
 *  variable, then each dimension the slice holds by its coordinate, as
 *  {@link composeExportName} writes it. `variable` is `undefined` when the
 *  handle no longer lists it, and the name then carries the index. */
function sliceExportName(
  variable: Pick<VariableInfo, "name" | "dims"> | undefined,
  spec: SliceSpec,
  source: string,
  ext: ExportExtension,
  axisOf: (dim: number) => AxisValues | null,
): string {
  const parts = variable ? heldSliceParts(variable.dims, spec, axisOf, memoAxisDecimals) : null;
  return composeExportName(
    { index: spec.variableIndex, parameter: variable?.name ?? null },
    { kind: "variable", name: source },
    ext,
    parts ?? [],
  );
}

/** An export that was waiting on a dialog when File: Revert File replaced
 *  the file it was asked of (#1219). The number it was asked at, and the
 *  layout it was offered, belong to the old file, so nothing is written. */
function refuseChangedExport(): void {
  void vscode.window.showErrorMessage(
    "Fieldglass: the file changed while the export was waiting. Export again."
  );
}

/** The file a save dialog's answer names, with `.<ext>` added when the name
 *  typed lacks it (#1039). On Linux the dialog saves a name as typed, so
 *  `out` was written with no extension. The name it gains can be a file the
 *  dialog never asked about replacing, so that is asked here. `undefined`
 *  when the dialog was dismissed, or the user keeps the file. */
async function saveDestination(
  dest: vscode.Uri | undefined,
  ext: ExportExtension,
): Promise<vscode.Uri | undefined> {
  if (!dest) return undefined;
  if (dest.path.toLowerCase().endsWith(`.${ext}`)) return dest;
  const named = dest.with({ path: `${dest.path}.${ext}` });
  try {
    await vscode.workspace.fs.stat(named);
  } catch {
    return named;
  }
  const replace = await vscode.window.showWarningMessage(
    `${path.posix.basename(named.path)} already exists. Replace it?`,
    { modal: true },
    "Replace",
  );
  return replace === "Replace" ? named : undefined;
}

// ---------------------------------------------------------------------------
// HTML rendering
// ---------------------------------------------------------------------------

function isNonNegativeInt(n: unknown): n is number {
  return typeof n === "number" && Number.isInteger(n) && n >= 0;
}

/// Compose the "Center" table cell: center name, the sub-center that produced
/// the field when the file names one, and the GRIB2 production status (Code
/// Table 1.3) so operational vs. research products are visible at a glance
/// without adding another column.
///
/// `subCentre` is `null` when the file names none; the check is nullish, so it
/// holds for `undefined` too (#288). A code no table names arrives as
/// `"Sub-center 105"` or `"Production status 99"` (#774) and is shown as such;
/// only the table's own `"Missing"` is left out.
function formatCenterCell(m: Pick<MessageListing, "originatingCentre" | "subCentre" | "identification">): string {
  const center = m.subCentre != null && m.subCentre !== ""
    ? `${m.originatingCentre} (${m.subCentre})`
    : m.originatingCentre;
  const status = productionStatus(m.identification);
  if (status && status !== "Missing") {
    return `${center} · ${status}`;
  }
  return center;
}

/** The GRIB2 production status, or `null` for an edition that has none: GRIB1
 *  carries no Code Table 1.3 field at all (#773). */
function productionStatus(id: Identification): string | null {
  switch (id.edition) {
    case "grib1":
      return null;
    case "grib2":
      return id.productionStatus;
    default: {
      const unreachable: never = id;
      void unreachable;
      return null;
    }
  }
}

/** The slice the render panel opens on: the variable's default axes (its
 *  CF-detected horizontals, else its last two dimensions; #1397) with every
 *  held index at 0. */
/** Whether a file with no variable to draw opens on its map page all the
 *  same (#2293, the owner's judgement of #1055, point 3): when what it holds
 *  is only coordinates (1-D, or 2-D latitude and longitude planes), or only
 *  variables this build can't decode. Its
 *  Variable picker then says no variable can be drawn, and its list says why
 *  for each. Any other such file, such as one of 1-D series, keeps the file
 *  page and its tables. */
function opensNothingOnMap(handle: Handle, variables: readonly VariableInfo[]): boolean {
  if (variables.length > 0) return variables.every((v) => !readable(v));
  let undrawable: ReturnType<Handle["undrawable"]>;
  try {
    undrawable = handle.undrawable();
  } catch {
    return false;
  }
  // A 2-D latitude or longitude plane is a coordinate too (#2389).
  return undrawable.length > 0
    && undrawable.every((u) => u.cause.code === "coordinate" || u.cause.code === "grid_coordinate");
}

/** What the slice panel of a file with nothing to draw is written from
 *  (#2293): no variable, which nothing is read or drawn from. */
const NO_VARIABLE: VariableInfo = {
  index: -1,
  name: "",
  dims: [],
  dtype: "",
  wholeNumbers: false,
  units: null,
  standardName: null,
  longName: null,
  validRange: null,
  cellMethods: null,
  detectedYDim: null,
  detectedXDim: null,
  defaultYDim: 0,
  defaultXDim: 0,
  detectedTimeDim: null,
  attributesNotRead: null,
  placedByName: null,
  notPlaced: null,
  coordinatesNotWritten: null,
  unreadable: null,
};

export function defaultSliceSpec(v: VariableInfo): SliceSpec {
  return {
    variableIndex: v.index,
    yDim: v.defaultYDim,
    xDim: v.defaultXDim,
    sliceIndices: v.dims.map(() => 0),
  };
}

/** What the render panel reads of a NetCDF or Zarr slice (#574): the variable's
 *  name and units, and the slice's own answers from `sliceGrid`, so the picker
 *  offers the reprojection targets exactly when the handle will draw them.
 *
 *  `grid` is `null` when the handle could not place the slice at all; the panel
 *  then offers the source view alone.
 *
 *  This is what the panel is written from. The picker can then move onto a
 *  variable or axes with a different answer, so every slice render sends its
 *  own in `GridReadyMessage.sliceGrid` and the picker follows that (#822). */
export function sliceField(
  v: VariableInfo,
  grid: SliceGrid | null,
  index = v.index,
): PanelField {
  return {
    index,
    parameter: v.name,
    // Typeset by the native side (ADR-0007), so a NetCDF slice's title line and
    // probe readout carry units the way a GRIB message's do.
    units: v.units,
    wholeNumbers: v.wholeNumbers,
    level: null,
    levelType: null,
    referenceTime: null,
    forecast: null,
    uvRelativeToGrid: null,
    reprojectable: grid?.reprojectable ?? false,
    // A slice the handle could not answer for at all still draws its source
    // view, and nothing places it.
    placement: grid?.placement ?? "unplaceable",
    supports: grid?.supports ?? NO_SUPPORT,
    // A slice is never a band-limited spectral field (#637).
    truncation: null,
    // Nor a GRIB ensemble member (#1395).
    ensembleMember: null,
    // Nor a GRIB derived forecast (#1850).
    derivedForecast: null,
    // Nor a turned HEALPix grid (#2103).
    gridTurned: null,
    grid: grid ? { label: grid.label } : null,
  };
}

/** The heading a render of this variable is labeled with. */
function sliceTitle(
  v: VariableInfo,
  index: number,
  // A Compare map is a difference of two fields, which holds whole numbers
  // only if both do; it reads as any field does (#1950).
  compare?: unknown,
): Pick<PanelField, "index" | "parameter" | "units" | "wholeNumbers"> {
  return { index, parameter: v.name, units: v.units, wholeNumbers: v.wholeNumbers && !compare };
}

/** The slice panel's projection caption: the container and the slice's family
 *  by its display name (#1057), `NetCDF slice — satellite view`. A slice the
 *  handle could not place reads as one nothing places. */
export function sliceCaption(container: string, grid: SliceGrid | null): string {
  return `${container} slice — ${grid ? gridFamilyName(grid.label) : gridFamilyName("source")}`;
}

/** How a message table or a panel caption states a message's size: the size
 *  label the file gives it where it has one (a truncation, an Nside, a reduced
 *  Gaussian's `N32`), else the raster's `ni×nj`, else `fallback`. A grid with
 *  no raster of its own has no `ni`/`nj` (`null`, #775), and a declared `0×0`
 *  is not a size either. */
function messageSize(m: Pick<MessageListing, "sizeLabel" | "grid">, fallback: string): string {
  const g = m.grid;
  return m.sizeLabel
    ?? (g?.ni != null && g.nj != null && g.ni > 0 && g.nj > 0 ? `${g.ni}×${g.nj}` : fallback);
}

/** A grid corner (#1466): the fewest decimals, at least two, that give the value
 *  back (or, for a single-precision corner, its float32 text), and at most six,
 *  the microdegrees GRIB2 stores. A derived far corner is computed, not stated,
 *  so it reads to as many as six. A coarse grid's corner reads `35.00` as
 *  before, and a corner of a grid finer than 0.01 degrees keeps the digits that tell it from its
 *  neighbor. The one writer of a corner, for the projection caption and the
 *  messages table alike. */
export function formatCorner(value: number): string {
  for (let decimals = 2; decimals < 6; decimals++) {
    const back = Number(value.toFixed(decimals));
    // A float32 corner (a NetCDF coordinate stored in single precision) is the
    // nearest float32 to its text, not equal to it as a double.
    if (Math.abs(back - value) < 1e-9 || (Math.fround(value) === value && Math.fround(back) === value)) {
      return value.toFixed(decimals);
    }
  }
  return value.toFixed(6);
}

/** The render panel's projection caption: the grid label and size, and the
 *  corner pair where the message has one. Exported for the tests, which hold
 *  it to Rust's answer for a grid nothing places (#1011). */
export function describeProjection(meta: Pick<MessageListing, "sizeLabel" | "grid">): string {
  const dims = messageSize(meta, "?");
  const type = meta.grid ? gridFamilyName(meta.grid.label) : "unknown grid";
  const corners = meta.grid?.corners;
  if (corners != null) {
    const [latFirst, lonFirst, latLast, lonLast] = corners;
    return `${type} ${dims} — ${formatCorner(latFirst)},${formatCorner(lonFirst)} → `
         + `${formatCorner(latLast)},${formatCorner(lonLast)} (grid coordinates)`;
  }
  return `${type} ${dims} (grid coordinates)`;
}

/** The file page of a GeoTIFF or a zipped Zarr store with nothing to draw
 *  (#1980, #2066): the list the editor's sidebar shows beside a map, as
 *  tables. Each image says why it can't be drawn twice: in the words the
 *  sidebar uses, marked as not drawn and linked to its tracking issue, and in
 *  full as the reader gave it, for a bug report (#2389). */
function renderContentsBody(inv: Inventory, store = false): string {
  const parts = [`<div class="dump-label">${escapeHtml(inv.label)}</div>`];
  if (inv.note) parts.push(`<div class="status">${escapeHtml(inv.note)}</div>`);
  parts.push(`<div class="status">${escapeHtml(nothingDrawable(store))}</div>`);
  for (const section of inv.sections) {
    if (section.chips) {
      if (section.chips.length === 0) continue;
      parts.push(`<h2>${escapeHtml(section.title)}</h2>`);
      parts.push(`<div class="status">${section.chips.map((c) => escapeHtml(c)).join(" · ")}</div>`);
      continue;
    }
    if (section.rows.length === 0) continue;
    const rows = section.rows.map((r) => {
      const why = r.reason == null ? "" : reasonHtml(r);
      // This page has no Details, so what they would hold is under the reason.
      const type = r.fullType ? `<div class="contents-reason">Type: ${escapeHtml(r.fullType)}</div>` : "";
      const full = r.fullReason && r.fullReason !== r.reason
        ? `<div class="contents-reason">${escapeHtml(r.fullReason)}</div>`
        : "";
      return `
      <tr class="contents-row">
        <td>${escapeHtml(r.name)}</td>
        <td>${escapeHtml(r.meta)}</td>
        <td>${why}${type}${full}</td>
      </tr>`;
    }).join("");
    parts.push(`
      <h2>${escapeHtml(section.title)}</h2>
      <div class="table-scroll">
      <table>
        <thead><tr><th>Name</th><th>Shape and type</th><th>Why it can't be drawn</th></tr></thead>
        <tbody>${rows}</tbody>
      </table>
      </div>`);
  }
  return parts.join("\n");
}

/** An attribute's strings as the pages show them (#1733). Guarded, as a
 *  page written from an older addon's metadata has no such fields. */
function attributeStrings(a: AttributeMeta): AttributeStrings {
  return { elements: a.elements ?? [], count: a.elementCount ?? 0 };
}

function renderDatasetBody(d: DatasetMeta, leftOut: readonly LeftOutArray[] = [], format = "netcdf"): string {
  // Long attribute strings are common in CF-Convention NetCDF files, and a
  // `history` can run to thousands of characters. A row shows the first
  // ATTR_PREVIEW_LIMIT of one, and the value opens to its whole text (#1232).
  // It used to be in the cell's title only, and the native tooltip stops near
  // 1,900 characters. A <details> needs no script, opens on a click or on
  // Enter or Space at its focused summary, and leaves the text selectable to
  // copy. A short value is plain text, as it always was.
  const ATTR_PREVIEW_LIMIT = 120;
  const isLong = (s: string): boolean => s.length > ATTR_PREVIEW_LIMIT;
  // A value past ATTR_FULL_LIMIT is cut there, and a note gives the size of
  // the whole: its UTF-8 size as shown here (a number array is its decimal
  // text, a multi-string its CDL form), not necessarily the file's bytes (#1572).
  const fullText = (s: string, html: (t: string) => string): string => {
    if (s.length <= ATTR_FULL_LIMIT) return html(s);
    return html(cutAtCharacter(s, ATTR_FULL_LIMIT))
      + `<span class="long-value-cut">… (${formatByteSize(Buffer.byteLength(s, "utf8"))} in all)</span>`;
  };
  // An attribute's text (`marks`) has its invisible characters drawn, as a
  // list's strings do (#1733), and a newline still breaks the line where the
  // view wraps.
  const previewAttr = (s: string, marks = false): string => {
    const html = marks ? (t: string): string => visibleTextHtml(t, true) : escapeHtml;
    if (!isLong(s)) return html(s);
    return `<details class="long-value"><summary>`
      + `<span class="long-value-less">Show less</span>`
      + `<span class="long-value-preview">${html(cutAtCharacter(s, ATTR_PREVIEW_LIMIT))}…</span></summary>`
      + `<div class="long-value-full">${fullText(s, html)}</div></details>`;
  };
  // The title a value's cell carries: the value itself, as before, for a short
  // one. A long one has none, which would only repeat a cut-off copy of what
  // opening the cell shows.
  const titleAttr = (s: string): string => (isLong(s) ? "" : ` title="${escapeHtml(s)}"`);
  // An attribute's value: a list of several strings one element at a time
  // (#1733), its one-line form, as `ncdump` prints it, kept for the cell's
  // title; any other value as above.
  const attrValue = (a: AttributeMeta): string => {
    const strings = attributeStrings(a);
    return isStringList(strings) ? stringListHtml(strings, true) : previewAttr(a.value, true);
  };
  // How many of a variable's attributes its row lists before the rest go
  // behind "+N more", which opens to them.
  const ATTRS_PREVIEWED = 3;

  const sections: string[] = [];

  if (!d.fullyParsed && d.note) {
    const versionLine = d.hdf5SuperblockVersion != null
      ? `<div class="status">HDF5 superblock version: ${d.hdf5SuperblockVersion}</div>`
      : "";
    sections.push(`
      <div class="netcdf-notice">
        <div class="dump-label">${escapeHtml(d.backingLabel)}</div>
        <div class="status">${escapeHtml(d.note)}</div>
        ${versionLine}
      </div>`);
    return sections.join("\n");
  }

  sections.push(`<div class="dump-label">${escapeHtml(d.backingLabel)}</div>`);

  if (d.dimensions.length > 0) {
    const rows = d.dimensions.map((dim) => `
      <tr>
        <td>${escapeHtml(dim.name)}</td>
        <td>${dim.isRecord ? `${dim.length} (unlimited)` : String(dim.length)}</td>
        <td>${dim.isRecord ? "record" : "fixed"}</td>
      </tr>`).join("");
    sections.push(`
      <h2>Dimensions</h2>
      <div class="table-scroll">
      <table>
        <thead><tr><th>Name</th><th>Length</th><th>Kind</th></tr></thead>
        <tbody>${rows}</tbody>
      </table>
      </div>`);
  }

  // The global attributes the reader could not read (#1604): one line, under
  // the heading even when none were read, so a file whose only globals were
  // left out does not look like one that has none. Plain text, never behind a
  // "Show more": the note is the point, and noteLine caps a long one.
  const globalsNotRead = noteLine(d.globalAttributesNotRead);
  const globalsNote = globalsNotRead
    ? `<div class="render-legend attrs-not-read">${escapeHtml(globalsNotRead)}</div>`
    : "";
  if (d.globalAttributes.length === 0 && globalsNote) {
    sections.push(`
      <h2>Global attributes</h2>
      ${globalsNote}`);
  }
  if (d.globalAttributes.length > 0) {
    const rows = d.globalAttributes.map((a) => `
      <tr>
        <td>${escapeHtml(a.name)}</td>
        <td>${escapeHtml(a.ncType)}</td>
        <td${titleAttr(a.value)}>${attrValue(a)}</td>
      </tr>`).join("");
    sections.push(`
      <h2>Global attributes</h2>
      <div class="table-scroll">
      <table>
        <thead><tr><th>Name</th><th>Type</th><th>Value</th></tr></thead>
        <tbody>${rows}</tbody>
      </table>
      </div>
      ${globalsNote}`);
  }

  if (d.variables.length > 0) {
    const rows = d.variables.map((v) => {
      const dims = v.dimensions.length > 0
        ? v.dimensions.map(escapeHtml).join(", ")
        : "—";
      const attr = (a: AttributeMeta) => `${escapeHtml(a.name)}=${attrValue(a)}`;
      const rest = v.attributes.slice(ATTRS_PREVIEWED);
      const attrPreview = v.attributes.length === 0
        ? "—"
        : v.attributes.slice(0, ATTRS_PREVIEWED).map(attr).join("; ") + (rest.length > 0
          ? `; <details class="more-attrs"><summary>+${rest.length} more</summary>`
            + rest.map((a) => `<div>${attr(a)}</div>`).join("") + `</details>`
          : "");
      // What the reader could not read of this variable's attributes
      // (#1604). The variable is still listed and drawn without them, and a
      // lost `units`, `_FillValue` or `calendar` changes what is drawn
      // (#1681), so the note is beside the attributes it is shown without.
      // Plain text, as the global line is.
      const notRead = noteLine(v.attributesNotRead);
      const notReadLine = notRead
        ? `<div class="render-legend attrs-not-read">${escapeHtml(notRead)}</div>`
        : "";
      // A variable this build cannot read is listed with the others, and
      // says so as the editor's list does, with the read's refusal in full
      // under it, as text rather than a tooltip (#2057, #2389).
      const unreadableLines = v.unreadable
        ? `<div class="render-legend unreadable-mark">${reasonHtml({
          target: null,
          name: v.name,
          meta: "",
          reason: causeReason(v.unreadable.cause, { format }),
          issue: v.unreadable.trackingIssue ?? null,
          details: [],
        })}</div><div class="render-legend unreadable-reason">${previewAttr(v.unreadable.reason)}</div>`
        : "";
      return `
      <tr>
        <td>${escapeHtml(v.name)}${unreadableLines}</td>
        <td>${escapeHtml(v.ncType)}</td>
        <td>${previewAttr(v.units || "—")}</td>
        <td>${dims}</td>
        <td>${attrPreview}${notReadLine}</td>
      </tr>`;
    }).join("");
    sections.push(`
      <h2>Variables</h2>
      <div class="table-scroll">
      <table>
        <thead><tr><th>Name</th><th>Type</th><th>Units</th><th>Dimensions</th><th>Attributes</th></tr></thead>
        <tbody>${rows}</tbody>
      </table>
      </div>`);
  }

  // Variables the reader had to leave out, listed after the ones it read.
  // Their absence from the table above is otherwise invisible, and a NetCDF-4
  // file mixing a compound or variable-length variable in with ordinary fields
  // is routine — a station-record file, a TROPOMI granule (#550).
  if (d.unsupportedVariables && d.unsupportedVariables.length > 0) {
    // Each says why in plain words from the reader's code, as the editor's
    // list does, with the reader's own words under it (#2389).
    const codes = new Map(leftOut.map((l) => [l.name, l]));
    const rows = d.unsupportedVariables.map((v) => {
      const coded = codes.get(v.name);
      const why = reasonHtml({
        target: null,
        name: v.name,
        meta: "",
        reason: coded ? causeReason(coded.cause, { format }) : FALLBACK_REASON,
        issue: coded?.trackingIssue ?? null,
        details: [],
      });
      return `
      <tr>
        <td>${escapeHtml(v.name)}</td>
        <td${titleAttr(v.reason)}><div class="unreadable-mark">${why}</div><div class="render-legend unreadable-reason">${previewAttr(v.reason)}</div></td>
      </tr>`;
    }).join("");
    sections.push(`
      <h2>Not drawn</h2>
      <div class="table-scroll">
      <table>
        <thead><tr><th>Name</th><th>Reason</th></tr></thead>
        <tbody>${rows}</tbody>
      </table>
      </div>
      <div class="render-legend">
        Fieldglass could not read these variables, for the reason given
        beside each.
      </div>`);
  }

  if (d.dimensions.length === 0 && d.globalAttributes.length === 0 && d.variables.length === 0 && !globalsNote) {
    sections.push(`<div class="status">Empty NetCDF dataset.</div>`);
  }

  return sections.join("\n");
}

/** A message is renderable when its values land on a raster: `"placed"`, or
 *  `"unplaceable"`, which still paints in its own grid coordinates. A message
 *  whose placement Rust refuses because the file is damaged is `"refused"`
 *  (#2119), and is not offered.
 *
 *  The answer is Rust's (`MessageInfo.placement`, #776), and it is about the
 *  values rather than the declared grid, so a spectral or HEALPix message —
 *  whose values are synthesized onto a lat/lon grid — is `"placed"`, and a
 *  bi-Fourier one, which has no raster at all, is `"no_raster"`. A template
 *  this build does not model (`"unsupported"`) is not offered either: nothing
 *  decodes it. This used to be a list of family names here. */
/** The Packing cell: the binding's friendly label for the identifier, the
 *  identifier itself without a binding, and "unknown" — the word the library
 *  used to send in band — where the data section's header could not be read
 *  (`packing` is `null`, #775). */
function packingCell(
  packing: string | null,
  native: { packingLabel(id: string): string } | null | undefined,
): string {
  if (packing == null) return "unknown";
  return native?.packingLabel(packing) ?? packing;
}

/** What the extension has attached to one GRIB2 document's handles
 *  (#1987). */
interface DocumentGrids {
  /** The files attached, in order, as paths. */
  attached: string[];
  /** Files beside the document that hold coordinates for its grids and
   *  disagree with each other, for the user to choose among. Empty once a
   *  choice places a grid. */
  disagreeing: string[];
}

/** One ICON grid the file page says a field waits for (#1987). */
export interface GridNeeded {
  /** `grid 47 (ICON-D2)`. */
  name: string;
  /** Which of the grid's point sets the fields are on
   *  (`numberOfGridInReference`). */
  reference: number;
  /** What its coordinates are, and where DWD publishes them. */
  coordinates: GridCoordinates;
  /** How many fields in the file are on it. */
  fields: number;
  /** The names of the files beside the document that disagree. */
  disagreeing: string[];
}

/** The ICON grids of `handle`'s fields that have no coordinates yet, by
 *  {@link gridKey}. Read from the placement, never from a refusal's words. */
function unresolvedGrids(handle: Handle): Map<string, UnstructuredGridInfo> {
  const out = new Map<string, UnstructuredGridInfo>();
  for (const m of listMessages(handle)) {
    if (m.placement === "grid_unresolved" && m.unstructuredGrid != null) out.set(gridKey(m.unstructuredGrid), m.unstructuredGrid);
  }
  return out;
}

/** The ICON grids of `handle`'s fields that are placed, by {@link gridKey}. */
function placedGrids(handle: Handle): Set<string> {
  const out = new Set<string>();
  for (const m of listMessages(handle)) {
    if (m.placement === "placed" && m.unstructuredGrid != null) out.add(gridKey(m.unstructuredGrid));
  }
  return out;
}

/** Attach `file` to `handle`; whether it was taken. A file that was taken
 *  before by another handle on the same bytes is taken again, so a refusal
 *  here means the file changed since. */
function attachGridFile(handle: Handle, file: string): boolean {
  try {
    handle.attachGridFile(file);
    return true;
  } catch (err) {
    console.error("[Fieldglass] a grid file no longer fits this file's grid:", file, err);
    return false;
  }
}

/** Attach `file` to `handle` and note it in `grids`, unless it is there. */
function attachTracked(handle: Handle, file: string, grids: DocumentGrids): void {
  if (grids.attached.includes(file)) return;
  if (attachGridFile(handle, file)) grids.attached.push(file);
}

/** What attaching `files`, in order, to a fresh session over `document`
 *  does, without touching the document's own: the grids then placed, or the
 *  refusal of the first that didn't fit. The session decides; nothing here
 *  reads a refusal's words. */
function tryGridFiles(
  native: FieldglassNative,
  document: FieldglassDocument,
  files: readonly string[],
): { placed: Set<string>; refused: unknown } {
  const scratch = native.open(document.bytes);
  try {
    for (const file of files) {
      try {
        scratch.attachGridFile(file);
      } catch (err) {
        return { placed: new Set(), refused: err ?? "refused" };
      }
    }
    return { placed: placedGrids(scratch), refused: null };
  } finally {
    scratch.close();
  }
}

/** The most of one file the look through a field's folder reads: 64 MiB, in
 *  all of its reads. That is room for a CLAT or CLON (586 kB for ICON-D2, a
 *  few MB for the global grid) and for the `clat` and `clon` of a grid
 *  NetCDF file up to the global R03B07 grid (2.9 million cells, 47 MB). A
 *  file that needs more, such as a CLAT followed by gigabytes of other bytes,
 *  which a GRIB2 search for the next message reads through, is passed over
 *  here. Choose Grid File… reads a chosen file without a limit, and so does
 *  the look through the files remembered for a grid, which the user chose.
 *
 *  It is also the most the grid's coordinates are read into, at 8 bytes a
 *  value for each half: 4 Mi cells, again room for R03B07. A file can store
 *  its coordinates in far less than that, as a regular grid's deflate to
 *  under a bit a cell, so without it a 1 MB file declaring 64 Mi cells cost
 *  2 GB and 8 s before it was refused (#2206). Over it, the file is refused
 *  from its headers and passed over as any file that doesn't fit is. */
const SCAN_READ_LIMIT = 64 * 1024 * 1024;

/** Whether `file` can be read now. */
function canReadNow(file: string): boolean {
  try {
    fs.accessSync(file, fs.constants.R_OK);
    return true;
  } catch {
    return false;
  }
}

/** The files at the top level of `document`'s folder that hold coordinates
 *  for one of its fields, by name, and whether they can all be attached
 *  together (ADR-0019 D2 step 4, owner decision 3 on #1987). Each is asked of
 *  a session over the document's bytes, which reads a file's headers and
 *  refuses one that holds nothing for it there; only a file that fits has
 *  its coordinates read, once while they agree. Folders below are not
 *  looked in.
 *
 *  The files found are attached together to `onto` while they agree, when
 *  it is given: a handle over the document with nothing attached, which
 *  then holds them when they all agree, and must not be kept when they
 *  don't. Without it, they are attached to a scratch session. */
function gridFilesBeside(
  native: FieldglassNative,
  document: FieldglassDocument,
  onto?: Handle,
): { found: string[]; agree: boolean } {
  // As URIs, so a name the folder lists is joined to the folder and can't
  // name a file outside it.
  const self = document.uri.fsPath;
  const folder = vscode.Uri.joinPath(document.uri, "..");
  let names: string[];
  try {
    names = fs.readdirSync(folder.fsPath).sort();
  } catch {
    return { found: [], agree: true };
  }
  const found: string[] = [];
  let agree = true;
  // Every file found so far, attached together while they agree.
  let together: Handle | undefined = onto;
  // Asks a file refused by `together` whether it fits on its own: kept
  // clean, as a refused attach keeps nothing.
  let alone: Handle | undefined;
  try {
    for (const name of names) {
      if (name.includes("/") || name.includes("\\")) continue;
      const file = vscode.Uri.joinPath(folder, name).fsPath;
      if (file === self) continue;
      try {
        if (!fs.statSync(file).isFile()) continue;
      } catch {
        continue;
      }
      if (agree) {
        together ??= native.open(document.bytes);
        try {
          together.attachGridFile(file, SCAN_READ_LIMIT);
          found.push(file);
          continue;
        } catch {
          // Not this file's grid, or other values for what the others hold.
        }
      }
      alone ??= native.open(document.bytes);
      try {
        alone.attachGridFile(file, SCAN_READ_LIMIT);
      } catch {
        continue;
      }
      // It holds coordinates, and they can't be attached with the others.
      found.push(file);
      agree = false;
      alone.close();
      alone = undefined;
    }
  } finally {
    if (together !== onto) together?.close();
    alone?.close();
  }
  return { found, agree };
}

/** Attach `files` to `handle` in order, stopping at the first it refuses:
 *  whether it took them all. */
function attachAll(handle: Handle, files: readonly string[]): boolean {
  for (const file of files) {
    try {
      handle.attachGridFile(file);
    } catch {
      return false;
    }
  }
  return true;
}

/** `used` closed, and a fresh handle over `document` in its place: for a
 *  handle given files it must not keep, since a session keeps every file it
 *  takes. */
function reopened(native: FieldglassNative, document: FieldglassDocument, used: Handle): Handle {
  used.close();
  return native.open(document.bytes);
}

/** Of `files`, which together place `grid` over `document`, the ones it
 *  needs: each is left out in turn, and stays out when the rest still place
 *  it. So a grid is remembered with its own CLAT and CLON, not with the
 *  files chosen for another grid in the same file. */
function filesServing(
  native: FieldglassNative,
  document: FieldglassDocument,
  files: readonly string[],
  grid: string,
): string[] {
  let kept = [...files];
  for (const file of files) {
    const without = kept.filter((f) => f !== file);
    if (without.length > 0 && tryGridFiles(native, document, without).placed.has(grid)) kept = without;
  }
  return kept;
}

/** The file page's note on the ICON grids its fields wait for (#1987): which
 *  grid, what its coordinates are and where DWD publishes them (as text:
 *  nothing is fetched), the files beside it that disagree, and a Choose Grid
 *  File… button. The grid's NetCDF file is offered only where it applies,
 *  DWD's cell centers (#2256, #2258). */
function renderGridsNeeded(grids: readonly GridNeeded[]): string {
  if (grids.length === 0) return "";
  const notes = grids.map((g) => {
    const which = g.fields === 1 ? "A field in this file is" : `${g.fields} fields in this file are`;
    const c = g.coordinates;
    const lines = [`${which} on ${escapeHtml(gridAndPoints(g.name, g.reference, c))}, ${escapeHtml(whereCoordinatesAre(c))}`];
    if (c.publishedAt) {
      lines.push(
        `DWD publishes them at <code>${escapeHtml(c.publishedAt.lat)}</code> and <code>${escapeHtml(c.publishedAt.lon)}</code>.`,
      );
    }
    if (g.disagreeing.length > 0) {
      lines.push(
        `These files in the same folder hold coordinates for it, and some of them disagree. Choose which to use: ${g.disagreeing.map((f) => `<code>${escapeHtml(f)}</code>`).join(", ")}.`,
      );
    }
    return `<p>${lines.join(" ")}</p>`;
  });
  return `
    <div class="grid-needed" role="note">
      ${notes.join("\n      ")}
      <button type="button" class="choose-grid">Choose Grid File…</button>
    </div>`;
}

/** The grid `name` a field is on, as the page names it: `grid 47 (ICON-D2)`
 *  for the cell centers, `the edges of grid 47 (ICON-D2)` for DWD's edge
 *  midpoints, and `grid 2 (ICON-CH2), reference 3` where this build doesn't
 *  know the point set and it isn't the cell centers. */
function gridAndPoints(name: string, reference: number, c: GridCoordinates): string {
  if (c.points === "edge") return `the edges of ${name}`;
  if (c.points === "cell" || reference === 1) return name;
  return `${name}, reference ${reference}`;
}

/** The rest of the page's sentence on a grid, after its name: where its
 *  coordinates are. */
function whereCoordinatesAre(c: GridCoordinates): string {
  if (c.names === null) {
    return "whose positions are in other files, its latitudes and longitudes (GRIB2 parameters 0/191/1 and 0/191/2).";
  }
  const kind = c.points === "cell" ? "cell positions" : "positions";
  const both = `whose ${kind} are in two other files, its ${c.names}.`;
  return c.inGridFile ? `${both} The grid's NetCDF file holds them too.` : both;
}

function messageIsRenderable(m: Pick<MessageListing, "placement">): boolean {
  // An unplaceable grid still draws in its own grid coordinates. One whose
  // placement Rust refuses is `"refused"` (#2119), and every other value,
  // including one a later release adds, is not drawn.
  return m.placement === "placed" || m.placement === "unplaceable";
}

/** Why a message that {@link messageIsRenderable} refuses cannot be drawn, in
 *  one plain sentence (#1465, #2389). The list row, the file page's cell and
 *  both refusals the panel gives (a Render click, a pick in the message
 *  picker) read this one function, so they never disagree.
 *
 *  Rust decides *that* the message has no raster (`placement`); this only says
 *  which of its causes it is, from the grid Rust reports (`label`, `ni`,
 *  `nj`), and keeps no list of families of its own. GRIB has no cause code
 *  yet (#1488), so it reads the grid label until one lands. `label` is the
 *  file's text for an unsupported template, so the caller escapes the result
 *  before it reaches markup. The reader's own reason, where it gave one, is
 *  {@link unrenderableDetail}, for the Details. */
export function unrenderableReason(
  m: Pick<MessageListing, "placement" | "grid" | "placementRefusal"> & {
    unstructuredGrid?: UnstructuredGridInfo | null;
    fingerprint?: MessageListing["fingerprint"];
  },
): string {
  switch (m.placement) {
    case "unsupported":
      // A modeled grid laid out some way the reader does not place, such as a
      // HEALPix scanning mode, says so in Rust's words (#2119), which go in
      // the Details.
      if (m.placementRefusal != null) return "Its grid is laid out in a way Fieldglass doesn't draw.";
      return unsupportedGridReason(m.grid?.label);
    case "predefined_unresolved": {
      const number = m.fingerprint?.edition === "grib1" ? m.fingerprint.gridNumber : null;
      return number != null
        ? `Uses predefined grid ${number}, which Fieldglass has no definition for.`
        : "Uses a predefined grid Fieldglass has no definition for.";
    }
    case "refused":
      // Damage Rust found where the message says where its points go, such
      // as a HEALPix `Lo` coded missing (#2103, #2119). No repair is safe:
      // nothing in the message says which longitude was meant (#2389).
      return "The grid description is damaged, so Fieldglass can't tell where its points go.";
    case "grid_unresolved": {
      // A GRIB2 §3.101 grid, such as ICON's, names its grid and leaves the
      // positions to other files: DWD's CLAT and CLON or ELAT and ELON, the
      // grid's NetCDF file for DWD's cell centers, or another center's
      // latitudes and longitudes. The row and the file page offer Choose
      // Grid File… (#1987, #2256, #2258).
      const g = m.unstructuredGrid;
      const names = g == null ? null : gridCoordinates(g).names;
      return `Its grid positions are in separate ${names ?? "latitude and longitude"} files.`;
    }
    case "no_raster": {
      const grid = m.grid;
      if (grid == null) return "The message has no grid description, so there is no map to draw.";
      // A template this build does not model that states zero points.
      if (isUnmodeled(grid.label)) return unsupportedGridReason(grid.label);
      if (grid.label === "bifourier") return "Holds bi-Fourier coefficients, which Fieldglass doesn't draw.";
      if (grid.nj === 0) return "The grid has 0 rows, so there is nothing to draw.";
      if (grid.ni === 0) return "The grid has 0 columns, so there is nothing to draw.";
      return "The grid has no points, so there is nothing to draw.";
    }
    default:
      // Details point at a reason only where the reader gave one (#2389).
      return m.placementRefusal != null
        ? "Fieldglass can't draw this message. Details has the reason."
        : "Fieldglass can't draw this message.";
  }
}

/** The reader's own words for why a message can't be drawn, where it gave
 *  some (#2103, #2119): what the Details hold under the plain reason, for a
 *  bug report. `null` for none. */
export function unrenderableDetail(m: Pick<MessageListing, "placementRefusal">): string | null {
  const refusal = m.placementRefusal;
  if (refusal == null) return null;
  return refusal.endsWith(".") ? refusal : `${refusal}.`;
}

/** What the panel's status line says of a message it can't draw: the plain
 *  reason, and for a field whose positions are in other files, how to choose
 *  them, since the line holds no button. */
export function unrenderableStatus(
  m: Parameters<typeof unrenderableReason>[0],
): string {
  const reason = unrenderableReason(m);
  return m.placement === "grid_unresolved"
    ? `${reason} Run Fieldglass: Choose Grid File… to choose them.`
    : reason;
}

/** `unsupported(3.4)` is a GRIB2 template, `unsupported(90)` a GRIB1 data
 *  representation type, each named by `gridFamilyName`. */
function unsupportedGridReason(label: string | undefined): string {
  if (!isUnmodeled(label)) return "Uses a grid Fieldglass doesn't draw.";
  return `Uses ${gridFamilyName(label)}, which Fieldglass doesn't draw.`;
}

/** A GRIB row of the list or the file page, for a message that can't be
 *  drawn: its plain reason, the reader's words for the Details, and Choose
 *  Grid File… where the positions are in other files. */
function unrenderableRow(
  m: Parameters<typeof unrenderableReason>[0],
): Pick<InventoryRow, "reason" | "fullReason" | "chooseGrid"> {
  return {
    reason: unrenderableReason(m),
    fullReason: unrenderableDetail(m),
    chooseGrid: m.placement === "grid_unresolved",
  };
}

/** The viewer's line when a file lists nothing: in GRIB's words for a GRIB
 *  file, and in no format's for any other (#1053). */
export function nothingListed(format: string): string {
  if (format === "grib1" || format === "grib2") return "No messages found.";
  return "Nothing to list in this file.";
}

/** What the editor's page says of the file it was written for, beyond its
 *  contents (#1069). */
export interface OpenedFile {
  /** The file's size in bytes; not shown when absent. */
  size?: number;
  /** The file reader, the native addon, failed to load, so nothing about
   *  the file could be read. */
  readerMissing?: boolean;
}

/** The page's line for a file it can't read because the file reader did
 *  not load (#1069). The notification `nativeNotLoaded` writes says the same
 *  once per window; this stays on each page it stopped. */
export const READER_MISSING_TEXT =
  "Fieldglass couldn't load its file reader, so it can't open this file or any other. " +
  "The fault is the extension's, not this file's. Reinstalling the extension may fix this; if it doesn't, " +
  "the notification's Details has the error to report.";

/** The page's line for a file whose first bytes are no format Fieldglass
 *  reads (#1069). */
export const UNRECOGNIZED_TEXT = "Fieldglass doesn't recognize this file's format from its first bytes.";

/** A file's size for the page: `146,344 bytes`, or `1.2 MiB (1,234,567
 *  bytes)` once it is a KiB or more. */
export function fileSizeText(bytes: number): string {
  const exact = `${bytes.toLocaleString("en-US")} ${bytes === 1 ? "byte" : "bytes"}`;
  return bytes < 1024 ? exact : `${formatByteSize(bytes)} (${exact})`;
}

/** The part of the editor's page for a file it shows nothing of (#1069):
 *  the format detected and the file's size, the formats Fieldglass reads,
 *  and Open With… for another editor. `detected` is the format's name, or
 *  `null` when nothing could check it. */
export function cantShowHtml(detected: string | null, size: number | undefined, listFormats = true): string {
  const format = detected ?? "not checked, since the file reader didn't load";
  const sized = size === undefined ? "" : ` Size: ${escapeHtml(fileSizeText(size))}.`;
  // A file in a format Fieldglass reads, with nothing in it to list, gains
  // nothing from the list of formats: its own is on it.
  const formats = listFormats
    ? `<h2 id="cant-show-heading">Formats Fieldglass reads</h2>
    ${supportedFormatsHtml()}`
    : "";
  return `<section class="cant-show"${listFormats ? ' aria-labelledby="cant-show-heading"' : ' aria-label="This file"'}>
    <p class="detected">Detected format: ${escapeHtml(format)}.${sized}</p>
    ${formats}
    <p><button type="button" class="open-with">Open With…</button> Choose another editor for this file.</p>
  </section>`;
}

/** A GRIB render panel's tab (#1038): the message's number and short name,
 *  and the file. The short name comes from a decoded (untrusted) file. VS
 *  Code renders panel titles as plain text, so there's no XSS, but control
 *  characters are stripped and the length capped so a hostile file can't
 *  garble the tab. */
function gribTabTitle(m: MessageListing, source: string): string {
  const abbr = cleanTitlePart(m.abbreviation);
  return composeTabTitle(`msg ${m.index}` + (abbr ? ` ${abbr}` : ""), source);
}

/** The file's messages grouped into hypercubes (#2292), or `null` when the
 *  reader could not group them: the list is then one row per message, as it
 *  was before groups. Nothing is decoded. A grouping that leaves a message
 *  out, or names one twice or past the end, is not used either, so every
 *  message is in the list exactly once whatever the reader answered. */
export function groupsOf(handle: Handle, count: number): MessageGroup[] | null {
  let groups: MessageGroup[];
  try {
    groups = handle.messageGroups();
  } catch (err) {
    console.error("[Fieldglass] Handle.messageGroups failed:", err);
    return null;
  }
  const seen = new Set<number>();
  for (const g of groups) {
    if (g.cells.length === 0) return null;
    for (const c of g.cells) {
      if (!isNonNegativeInt(c.message) || c.message >= count || seen.has(c.message)) return null;
      if (c.at.length !== g.dimensions.length) return null;
      const sizes = g.dimensions.map((d) => d.values.length);
      if (c.at.some((at, d) => !isNonNegativeInt(at) || at >= (sizes.find((_, i) => i === d) ?? 0))) return null;
      seen.add(c.message);
    }
  }
  return seen.size === count ? groups : null;
}

/** The groups as the editor's page holds them (#2293). */
function pageGroups(groups: readonly MessageGroup[]): PageGroup[] {
  const dims = (ds: MessageGroup["dimensions"]) =>
    ds.map((d) => ({ kind: d.kind, values: d.values.map((v) => ({ label: v.label, number: v.number, time: v.time })) }));
  return groups.map((g) => ({
    id: g.id,
    label: g.label,
    dimensions: dims(g.dimensions),
    fixed: dims(g.fixed),
    cells: g.cells.map((c) => ({ message: c.message, at: [...c.at], validTime: c.validTime })),
  }));
}

/** The field a GRIB file opens on (#1055, #2293): with groups, the first
 *  group whose first message can be drawn, at that message; without, the
 *  first message that can be drawn. `undefined` when none can. */
export function firstDrawableMessage(
  listed: readonly MessageListing[],
  groups: readonly MessageGroup[] | null,
): MessageListing | undefined {
  if (groups) {
    for (const g of groups) {
      const m = listed.find((x) => x.index === g.cells[0]?.message);
      if (m && messageIsRenderable(m)) return m;
    }
  }
  return listed.find(messageIsRenderable);
}

/** How a list names the values along a group's dimension, counted: `31
 *  levels`, `17 forecasts`, `20 members`, `2 runs` (#2293). A kind a later
 *  release adds is counted as values. */
function dimensionCount(kind: string, n: number): string {
  const nouns = new Map<string, [string, string]>([
    ["level", ["level", "levels"]],
    ["forecast", ["forecast", "forecasts"]],
    ["member", ["member", "members"]],
    ["reference_time", ["run", "runs"]],
  ]);
  const [one, many] = nouns.get(kind) ?? ["value", "values"];
  return `${n} ${n === 1 ? one : many}`;
}

/** What a group of several messages spans, as its row says it (#2293):
 *  `31 levels × 17 forecasts`, then the members and the runs, and the one
 *  forecast every message shares when the forecast does not vary. */
export function groupSpan(g: Pick<MessageGroup, "dimensions" | "fixed">): string {
  const order = ["level", "forecast", "member", "reference_time"];
  const rank = (k: string) => (order.includes(k) ? order.indexOf(k) : order.length);
  const counts = [...g.dimensions]
    .sort((a, b) => rank(a.kind) - rank(b.kind))
    .map((d) => dimensionCount(d.kind, d.values.length))
    .join(" × ");
  const forecast = g.fixed.find((d) => d.kind === "forecast")?.values[0]?.label;
  return [counts, forecast].filter((x) => !!x).join(" · ");
}

/** Each grouped message's level as its group words it (#2309), by message
 *  index: the value its level slider shows at the message's cell, or the
 *  one level the group is at, such as `1000 hPa` or `2 m above ground`. So
 *  one level reads one way on the screen, in hectopascals where it is a
 *  pressure, wherever the editor names it (owner decision on #2293,
 *  question 3). A message whose group has no level (a surface that names a
 *  place, such as `Mean sea level`) is not in the map. */
export function groupLevelLabels(groups: readonly MessageGroup[] | null): Map<number, string> {
  const out = new Map<number, string>();
  for (const g of groups ?? []) {
    const d = g.dimensions.findIndex((x) => x.kind === "level");
    const values = g.dimensions.find((x) => x.kind === "level")?.values ?? [];
    const fixed = g.fixed.find((x) => x.kind === "level")?.values[0]?.label;
    for (const c of g.cells) {
      // `groupsOf` checked each position is inside its dimension.
      const [at] = c.at.slice(d, d + 1);
      const [value] = d >= 0 && at !== undefined ? values.slice(at, at + 1) : [];
      const label = d >= 0 ? value?.label : fixed;
      if (label) out.set(c.message, label);
    }
  }
  return out;
}

/** Message `m`'s level as the editor names it: its group's words
 *  ({@link groupLevelLabels}) where `levels` has them, else the level and
 *  level type as the reader shows them. */
function messageLevelText(m: Pick<MessageListing, "index" | "level" | "levelType" | "displayLevel" | "displayLevelType">, levels: ReadonlyMap<number, string>): string | null {
  return levels.get(m.index) ?? levelPhrase(shownLevel(m));
}

/** Message `m` with its level and level type as the reader shows them,
 *  `MessageListing.displayLevel` and `displayLevelType` (#2328): in
 *  hectopascals where GRIB2 states the level in pascals (#2309, owner
 *  decision on #2293 question 3), so `85000` and `Isobaric surface (Pa)` read
 *  `850` and `Isobaric surface (hPa)`. Rust converts, from the message's
 *  codes, so the extension keeps no list of the types stated in pascals. */
export function shownLevel<T extends Pick<MessageListing, "level" | "levelType" | "displayLevel" | "displayLevelType">>(m: T): T {
  return { ...m, level: m.displayLevel, levelType: m.displayLevelType };
}

/** A message in a group's Details: its level, forecast and member. */
function cellLine(m: MessageListing, levels: ReadonlyMap<number, string>): string {
  return [messageLevelText(m, levels), m.forecast, memberLabel(m), derivedLabel(m)].filter((x) => !!x).join(" · ") || "—";
}

/** The editor's list of a GRIB file (#1055). With `groups` (#2293), one row
 *  per group in the reader's order, each in one style (owner decision on
 *  #2293, question 8): the group's label, `Name · level type` or `Name ·
 *  level`, over its short name and what it spans, `TMP · 31 levels · +24h`
 *  or, for a group of one, `TMP · +24h`. A row draws its group's first
 *  message, and its Details list its messages by number. Without groups,
 *  every message in file order, named by its number. A row that can be
 *  drawn is a button, one that cannot says why (#1525). A message's details
 *  hold every column of the message table the editor showed before, so
 *  nothing it showed is lost. */
export function gribInventory(messages: MessageListing[], groups: MessageGroup[] | null = null): Inventory {
  const levels = groupLevelLabels(groups);
  const rows = messageRows(messages, levels);
  const edition = messages[0]?.identification.edition;
  const count = messages.length === 1 ? "1 message" : `${messages.length} messages`;
  // `edition` is the API's closed union, "grib1" or "grib2".
  // eslint-disable-next-line security/detect-object-injection
  const label = `${(edition && FORMAT_LABELS[edition]) || "GRIB"} · ${count}`;
  if (!groups) return { label, note: null, sections: [{ id: "messages", title: "Messages", rows }] };
  const byIndex = new Map(messages.map((m, i) => [m.index, i]));
  const grouped: InventoryRow[] = groups.map((g, ordinal) => {
    const members = g.cells.map((c) => c.message);
    const first = messages[byIndex.get(members[0]) ?? -1];
    const own = rows[byIndex.get(members[0]) ?? -1];
    if (!first || !own) return { ...own, group: { ordinal, messages: members } };
    if (members.length === 1) {
      // A group of one: its message's Details, its number first, as a group
      // of several lists its messages by number. One the reader did not
      // group says why.
      const details: InventoryRow["details"] = [
        ["Message", `#${first.index}`],
        ...own.details,
        ...(g.notGrouped ? [["Not grouped", g.notGrouped] as const] : []),
      ];
      return {
        ...own,
        name: g.label,
        // What the message's own row said beside its level and time stays:
        // its member and derived forecast where the label does not say them
        // (#1395, #1850), a spectral message drawn by its truncation (#2062)
        // and a HEALPix grid drawn turned (#2103).
        meta: [
          first.abbreviation,
          groupSpan(g),
          ...[memberLabel(first), derivedLabel(first)].filter((x) => x && !g.label.includes(x)),
          first.countsDisagree != null ? "counts disagree" : null,
          first.gridTurned != null ? "grid turned" : null,
        ].filter((x) => !!x).join(" · "),
        details,
        group: { ordinal, messages: members },
      };
    }
    const details: Array<[string, string]> = [
      ["Parameter", first.parameter ?? "—"],
      ["Short name", first.abbreviation ?? "—"],
      ["Units", first.units ?? "—"],
      ["Level type", first.displayLevelType ?? "—"],
      ["Spans", groupSpan(g)],
      ...g.cells.map((c): [string, string] => {
        const m = messages[byIndex.get(c.message) ?? -1];
        return [`#${c.message}`, m ? cellLine(m, levels) : "—"];
      }),
    ];
    return {
      target: own.target,
      name: g.label,
      meta: [first.abbreviation, groupSpan(g)].filter((x) => !!x).join(" · "),
      reason: own.reason,
      details,
      group: { ordinal, messages: members },
    };
  });
  return { label, note: null, sections: [{ id: "messages", title: "Fields", rows: grouped }] };
}

/** One row per message, in file order: the list before groups (#1055). Each
 *  level reads as `levels` words it, where it has the message. */
function messageRows(messages: MessageListing[], levels: ReadonlyMap<number, string>): InventoryRow[] {
  const native = loadNative();
  const corner = (v: number | null | undefined) => (v != null ? formatCorner(v) : "—");
  return messages.map((m) => {
    const corners = m.grid?.corners;
    const named = m.abbreviation ?? m.parameter;
    // The level in hectopascals where the message states it in pascals
    // (#2309, #2328), its group's words over that where it has a group.
    const hpa = shownLevel(m);
    const details: Array<[string, string]> = [
      ["Parameter", m.parameter ?? "—"],
      ["Short name", m.abbreviation ?? "—"],
      ["Units", m.units ?? "—"],
      ["Level", levels.get(m.index) ?? hpa.level ?? "—"],
      ["Level type", hpa.levelType ?? "—"],
      ["Reference time", m.referenceTime],
      ["Forecast", m.forecast ?? "—"],
    ];
    if (m.ensembleMember != null) details.push(["Member", String(m.ensembleMember)]);
    if (m.derivedForecast != null) details.push(["Derived", m.derivedForecast]);
    // A spectral message whose counts disagree with its truncation, drawn by
    // the truncation anyway (#2062): the row says so, and its Details say
    // what disagreed, in Rust's words.
    if (m.countsDisagree != null) details.push(["Counts", m.countsDisagree]);
    // A HEALPix grid drawn turned from the standard one (#2103): the row says
    // so, and its Details say how, in Rust's words.
    if (m.gridTurned != null) details.push(["Turned", noteLine(m.gridTurned)]);
    details.push(
      ["Grid", m.grid ? gridFamilyName(m.grid.label) : "—"],
      ["Size", messageSize(m, "—")],
      ["Bounds (lat,lon)", corners != null
        ? `${corner(corners[0])},${corner(corners[1])} → ${corner(corners[2])},${corner(corners[3])}`
        : "—"],
      ["Packing", packingCell(m.packing, native)],
      ["Center", formatCenterCell(m)],
    );
    return {
      target: messageIsRenderable(m) ? { kind: "message", index: m.index } : null,
      name: `#${m.index}` + (named ? ` ${named}` : ""),
      meta: [
        m.abbreviation && m.parameter ? m.parameter : null,
        messageLevelText(m, levels),
        m.forecast,
        memberLabel(m),
        derivedLabel(m),
        m.countsDisagree != null ? "counts disagree" : null,
        m.gridTurned != null ? "grid turned" : null,
      ].filter((s) => !!s).join(" · "),
      ...(messageIsRenderable(m) ? { reason: null } : unrenderableRow(m)),
      details,
    };
  });
}

/** The editor's list of a NetCDF or HDF5 file, or a Zarr store (#1055), laid
 *  out as xarray shows a dataset: Dimensions, Coordinates, Data variables
 *  and Attributes, with the arrays the reader left out after the variables.
 *  `dataset` is a file's own description, which a store does not have; its
 *  list is read off the handle alone, without attributes. `drawable` is the
 *  variables a slice can be drawn from ({@link listVariables}), each a
 *  button. Every other array says why it can't be drawn: the reader's own
 *  reason (`undrawable`, `undecodable`, `leftOut`). */
export function sliceInventory(
  handle: Handle,
  drawable: VariableInfo[],
  dataset: DatasetMeta | undefined,
  container: string,
): Inventory {
  const read = <T,>(f: () => T[]): T[] => {
    try {
      return f();
    } catch (err) {
      console.error("[Fieldglass] listing the contents failed:", err);
      return [];
    }
  };
  const dims = dataset?.dimensions.map((d) => ({ name: d.name, length: d.length, record: d.isRecord }))
    ?? read(() => handle.dimensions()).map((d) => ({ name: d.name, length: d.length, record: false }));
  const dimNames = new Set(dims.map((d) => d.name));
  const dimLengths = new Map(dims.map((d) => [d.name, d.length]));
  const byName = new Map(drawable.map((v) => [v.name, v]));
  const undrawable = new Map(read(() => handle.undrawable()).map((u) => [u.name, u]));
  let format: string | undefined;
  try {
    format = handle.format();
  } catch {
    // Left unsaid: the format changes only a 16-bit float's words.
  }
  // A reason in plain words from the reader's code (#2389), with the
  // variable's own dimensions for a line of values; the reader's own words
  // go in the row's Details.
  const because = (cause: LeftOutCause, dimList: readonly string[], detail: boolean): string =>
    causeReason(cause, {
      format,
      dims: dimList.map((name) => ({ name, length: dimLengths.get(name) ?? 0 })),
      detail,
    });
  // A variable a read cannot decode is still listed (#1855), and marked with
  // the codec by name (#1136). The handle's list names a coordinate or other
  // array the picker does not offer as well as a variable, so each is marked
  // from it, whatever section it is in, on a NetCDF file and a Zarr store
  // alike (#2057).
  const undecodable = new Map(read(() => handle.undecodable()).map((u) => [u.name, u]));
  const unreadableOf = (name: string): { reason: string; cause: LeftOutCause; trackingIssue?: number | null } | null =>
    byName.get(name)?.unreadable ?? undecodable.get(name) ?? null;
  const metas = new Map((dataset?.variables ?? []).map((v) => [v.name, v]));
  // The file's own order where it has one, else the handle's.
  const names = dataset
    ? dataset.variables.map((v) => v.name)
    : [...drawable.map((v) => v.name), ...undrawable.keys()];
  const seen = new Set<string>();
  const coordinates: InventoryRow[] = [];
  const variables: InventoryRow[] = [];
  for (const name of names) {
    if (seen.has(name)) continue;
    seen.add(name);
    const info = byName.get(name);
    const meta = metas.get(name);
    const dimList = meta?.dimensions ?? info?.dims.map((d) => d.name) ?? [];
    const type = meta?.ncType ?? info?.dtype ?? null;
    const units = meta?.units ?? info?.units ?? null;
    const details: Array<[string, string, AttributeStrings?]> = [];
    if (units) details.push(["Units", units]);
    for (const a of meta?.attributes ?? []) details.push([a.name, a.value, attributeStrings(a)]);
    // Listed, but a variable this build cannot read offers no Draw button:
    // every render of it would fail. It says which codec, and the read's
    // refusal is in its Details (#1136, #2057).
    const unreadable = unreadableOf(name);
    const drawn = info && !unreadable ? info : undefined;
    const why = unreadable ?? (info ? null : undrawable.get(name) ?? null);
    // A coordinate variable is named for its dimension, as CF and xarray
    // take it; it is listed under Coordinates even where it can be drawn.
    const coordinate = dimNames.has(name);
    const row: InventoryRow = {
      target: drawn ? { kind: "variable", index: drawn.index } : null,
      name,
      meta: [
        dimList.length > 0 ? `(${dimList.join(", ")})` : null,
        type,
        units,
      ].filter((s) => !!s).join(" "),
      // Under Coordinates a coordinate's place says what it is, so it is
      // marked with no line (#2389).
      reason: drawn
        ? null
        : why == null
          ? FALLBACK_REASON
          : coordinate && why.cause.code === "coordinate" ? "" : because(why.cause, dimList, !!why.reason),
      fullReason: why?.reason ?? null,
      fullType: why ? typeInFull(why.cause) : null,
      issue: why?.trackingIssue ?? null,
      details,
      note: noteLine(meta?.attributesNotRead ?? null),
    };
    (coordinate ? coordinates : variables).push(row);
  }
  // What the reader left out (#709, #550), each with why, and the variables a
  // NetCDF-4 file holds in a type it does not decode, which only the file's
  // description names.
  const notRead: InventoryRow[] = [];
  const leftOut: Array<{ name: string; reason: string; cause?: LeftOutCause; trackingIssue?: number | null }> = [
    ...read(() => handle.leftOut()),
    ...(dataset?.unsupportedVariables ?? []),
  ];
  for (const u of leftOut) {
    if (seen.has(u.name)) continue;
    seen.add(u.name);
    // Marked as a variable's row is, should one of these be unreadable too.
    // One only the file's description names has no code, so it says the
    // fallback, with the reader's words in its Details.
    const why = unreadableOf(u.name) ?? (u.cause ? { reason: u.reason, cause: u.cause, trackingIssue: u.trackingIssue } : null);
    notRead.push({
      target: null,
      name: u.name,
      meta: "",
      reason: why ? because(why.cause, [], !!why.reason) : fallbackReason(!!u.reason),
      fullReason: why?.reason ?? u.reason,
      issue: why?.trackingIssue ?? null,
      details: [],
    });
  }
  const sections: InventorySection[] = [];
  if (dims.length > 0) {
    sections.push({
      id: "dimensions",
      title: "Dimensions",
      rows: [],
      chips: dims.map((d) => `${d.name}: ${d.length}${d.record ? " (unlimited)" : ""}`),
    });
  }
  if (coordinates.length > 0) sections.push({ id: "coordinates", title: "Coordinates", rows: coordinates });
  sections.push({ id: "variables", title: "Data variables", rows: variables });
  if (notRead.length > 0) sections.push({ id: "not-read", title: "Not read", rows: notRead });
  if (dataset && (dataset.globalAttributes.length > 0 || dataset.globalAttributesNotRead)) {
    sections.push({
      id: "attributes",
      title: "Attributes",
      rows: dataset.globalAttributes.map((a) => ({
        target: null,
        name: a.name,
        meta: a.value,
        strings: attributeStrings(a),
        reason: null,
        details: [],
      })),
      note: noteLine(dataset.globalAttributesNotRead),
    });
  }
  const label = dataset?.backingLabel ?? container;
  return {
    label,
    note: dataset && !dataset.fullyParsed ? dataset.note : null,
    sections,
  };
}

/** Exported for tests: the P1 edit path is dormant (`editable` is false at the
 *  call site), so nothing else exercises the markup it would produce. */
export function renderHtml(
  webview: vscode.Webview,
  format: string,
  filePath: string,
  messages: MessageListing[] | undefined,
  dataset: DatasetMeta | undefined,
  headerBytes: Uint8Array | undefined,
  editable: boolean,
  // The number the provider wrote this page under, which the page sends back
  // on every message (#1217).
  page = 0,
  // The list of a file that has no description of its own, a GeoTIFF with
  // nothing to draw (#1980), as the editor's sidebar would show it.
  contents?: Inventory,
  // Why a ZIP archive (format `zip`) held no Zarr store this build reads
  // (#2066).
  zipRefusal?: string,
  // The ICON grids the file's fields wait for (#1987).
  gridsNeeded: readonly GridNeeded[] = [],
  // The file's size, and whether the file reader failed to load, for the
  // page of a file Fieldglass can't show (#1069).
  opened: OpenedFile = {},
  // What the reader left out of a NetCDF file, each with its code, for the
  // page's "Not drawn" table (#2389).
  leftOut: readonly LeftOutArray[] = [],
): string {
  const readerMissing = opened.readerMissing === true;
  // FORMAT_LABELS is a closed Record<string, string>; `format` originates
  // from native detect_bytes which returns one of a fixed set of tokens.
  // eslint-disable-next-line security/detect-object-injection
  const label = readerMissing ? "Not read" : FORMAT_LABELS[format] ?? "Unknown";
  const filename = path.basename(filePath);
  const isKnown = !readerMissing && format !== "unknown" && format !== "zip";
  const cspNonce = nonce();

  let bodyContent = "";

  if (readerMissing) {
    // Nothing about the file is known: the reader that would say is missing
    // (#1069). That is the extension's fault, not the file's, so the page
    // says so rather than showing the file as one it doesn't recognize.
    bodyContent = `<div class="status reader-missing">${escapeHtml(READER_MISSING_TEXT)}</div>
    ${cantShowHtml(null, opened.size)}`;
  } else if (messages && messages.length > 0) {
    // A field with nothing to report is `null` (#574); the check is nullish
    // anyway, so it holds for `undefined` too — a grid-less message (e.g.
    // GRIB1 spectral) has no bounds.
    const fmt1 = (v: number | null | undefined) => v != null ? formatCorner(v) : "—";
    const native = loadNative();
    // A Member column only for a file that holds an ensemble member, which
    // is all that tells two members of one field apart (#1395).
    const hasMember = messages.some((m) => m.ensembleMember != null);
    // A Derived column likewise, only for a file that holds a derived
    // forecast, which is all that tells its mean from its spread (#1850).
    const hasDerived = messages.some((m) => m.derivedForecast != null);
    const rows = messages.map((m) => {
      // A message with no raster shape (spectral, HEALPix) has no Ni×Nj but
      // does state its size, as a truncation or an Nside — showing that is the
      // difference between "we don't know" and "the file says so, in its own
      // units". The label wins where both exist: a reduced Gaussian grid has
      // an Ni×Nj here, but it is the widest row paired with the row count, a
      // raster Fieldglass derives for rendering rather than anything the file
      // says. The file says `N32`, and so does every other tool (#500).
      // Absent values are `null`, and these are nullish checks either way
      // (#288).
      //
      // This cell used to hold only numbers and a dash, so it was interpolated
      // raw; it now carries a string built from a decoded file, and is escaped
      // on the same rule the panel title and the projection caption follow.
      // Rust builds the label from integers alone, so nothing hostile can
      // reach here today — the escape is so that stays true of the *cell*
      // rather than of one `format!` in another crate.
      const gridDims = messageSize(m, "—");
      const corners = m.grid?.corners;
      const gridBounds = corners != null
        ? `${fmt1(corners[0])},${fmt1(corners[1])} → ${fmt1(corners[2])},${fmt1(corners[3])}` : "—";
      // The edit writes the raw P1 octet, so the box has to show that octet —
      // not `forecastHours`, which is normalized (a 3-hourly unit reports 12
      // for a P1 of 4, and saving the untouched box would have tripled the
      // lead). There is no octet wherever a one-octet edit is meaningless (a
      // GRIB2 message, or a GRIB1 16-bit P1), and those messages stay
      // read-only.
      const p1 = refreshedP1Value(m);
      const fcstCell = editable && p1 != null
        ? `<input type="number" class="p1-input" data-message-index="${m.index}" min="0" max="255" step="1" value="${p1}" />`
        : escapeHtml(m.forecast ?? "—");
      const idx = m.index;
      // The page is the editor's only for a file with nothing to draw (#1055),
      // so each message says why it can't be drawn, in the row itself (#1628).
      // A row does nothing when clicked (#1702).
      const renderCell = messageIsRenderable(m)
        ? ""
        : (() => {
          const row = unrenderableRow(m);
          const detail = row.fullReason
            ? `<div class="contents-reason">${escapeHtml(row.fullReason)}</div>`
            : "";
          // The page's note on the grid offers Choose Grid File… once, above
          // the table, so the row does not repeat it.
          return `<div class="render-na">${reasonHtml({ target: null, name: "", meta: "", details: [], ...row, chooseGrid: false })}</div>${detail}`;
        })();
      return `
      <tr class="msg-row" data-message-index="${idx}">
        <td>${idx}</td>
        <td class="render-cell">${renderCell}</td>
        <td>${escapeHtml(m.parameter ?? "")}</td>
        <td>${escapeHtml(m.abbreviation ?? "")}</td>
        <td>${escapeHtml(m.units ?? "")}</td>
        <td>${escapeHtml(m.displayLevel ?? "—")}</td>
        <td>${escapeHtml(m.displayLevelType ?? "—")}</td>
        <td>${escapeHtml(m.referenceTime ?? "")}</td>
        <td>${fcstCell}</td>${hasMember ? `
        <td>${escapeHtml(String(m.ensembleMember ?? "—"))}</td>` : ""}${hasDerived ? `
        <td>${escapeHtml(m.derivedForecast ?? "—")}</td>` : ""}
        <td>${escapeHtml(m.grid ? gridFamilyName(m.grid.label) : "—")}</td>
        <td>${escapeHtml(gridDims)}</td>
        <td>${gridBounds}</td>
        <td>${escapeHtml(packingCell(m.packing, native))}</td>
        <td>${escapeHtml(formatCenterCell(m))}</td>
      </tr>`;
    }).join("");
    const fcstHeader = editable ? "Fcst (p1)" : "Fcst";
    bodyContent = `${renderGridsNeeded(gridsNeeded)}
    <div class="table-scroll">
    <table>
      <thead>
        <tr>
          <th>#</th><th class="render-cell">Why it can't be drawn</th><th>Parameter</th><th>Abbrev</th><th>Units</th>
          <th>Level</th><th>Level Type</th><th>Reference Time</th><th>${fcstHeader}</th>${hasMember ? "<th>Member</th>" : ""}${hasDerived ? "<th>Derived</th>" : ""}
          <th>Grid</th><th>Size</th><th>Bounds (lat,lon)</th><th>Packing</th><th>Center</th>
        </tr>
      </thead>
      <tbody>${rows}</tbody>
    </table>
    </div>`;
  } else if (dataset) {
    bodyContent = renderDatasetBody(dataset, leftOut, format);
  } else if (contents) {
    bodyContent = renderContentsBody(contents, format === "zarr");
  } else if (!isKnown && headerBytes && headerBytes.length > 0) {
    const hex = Array.from(headerBytes)
      .map((b) => b.toString(16).padStart(2, "0"))
      .join(" ");
    const ascii = Array.from(headerBytes)
      .map((b) => (b >= 0x20 && b < 0x7f ? String.fromCharCode(b) : "."))
      .join("");
    const refusal = format === "zip"
      ? `<div class="status">Fieldglass can't read a Zarr store from this ZIP archive.</div>`
        + (zipRefusal ? `<div class="status">${escapeHtml(zipRefusal)}</div>` : "")
      : "";
    const unrecognized = format === "zip"
      ? ""
      : `<div class="status">${escapeHtml(UNRECOGNIZED_TEXT)}</div>`;
    bodyContent = `${refusal}${unrecognized}
    ${cantShowHtml(label, opened.size)}
    <div class="header-dump">
      <div class="dump-label">First ${counted(headerBytes.length, "byte")}</div>
      <code class="hex">${hex}</code>
      <code class="ascii">${escapeHtml(ascii)}</code>
    </div>`;
  } else {
    // "Messages" is GRIB's word. A NetCDF file whose metadata could not be
    // read, or an empty file, has none of them to be missing (#1053).
    const nothing = opened.size === 0 ? "This file is empty." : nothingListed(format);
    bodyContent = `<div class="status">${escapeHtml(nothing)}</div>
    ${cantShowHtml(label, opened.size, opened.size === 0)}`;
  }

  // Webview Content-Security-Policy. The CSP IS the security boundary that
  // makes enabling scripts safe: it blocks every loader except the webview's
  // own origin and a per-document nonce for the page's one script, the
  // bundled `out/webview/editor.js` (#1809). No 'unsafe-inline' on
  // script-src, no 'unsafe-eval' anywhere. Image sources
  // include `blob:` and `data:` because the canvas-painted render may be
  // exported via `toDataURL()` for save-image affordances later, and `data:`
  // covers small inline tile previews. `style-src` keeps `'unsafe-inline'`
  // only because VS Code-themed inline styles drive layout colors.
  // `font-src` is the codicon font (#1056), from the pages' own folder.
  const csp = [
    `default-src 'none'`,
    `script-src 'nonce-${cspNonce}'`,
    `style-src ${webview.cspSource} 'unsafe-inline'`,
    `img-src ${webview.cspSource} blob: data:`,
    `font-src ${webview.cspSource}`,
  ].join("; ");

  const script = pageScriptTags(webview, cspNonce, "editor", { page, editable } satisfies EditorPageData);

  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta http-equiv="Content-Security-Policy" content="${csp}" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Fieldglass</title>
  <style>
    /* An author display rule beats the user-agent [hidden] rule, so any element
       given a display and toggled with hidden showed anyway (#1035). One rule
       here means no element needs its own override. */
    [hidden] { display: none !important; }
    body {
      font-family: var(--vscode-font-family);
      color: var(--vscode-foreground);
      background: var(--vscode-editor-background);
      padding: 2rem;
      margin: 0;
    }
${THEME_CONTROLS_CSS}
${codiconStyles(webview)}
    h1 { font-size: 1.4rem; margin-bottom: 0.25rem; }
    h2 { font-size: 1.05rem; margin-top: 1.5rem; margin-bottom: 0.4rem; color: var(--vscode-descriptionForeground); font-weight: 600; }
    .netcdf-notice { margin-top: 1rem; }
    .subtitle { color: var(--vscode-descriptionForeground); font-size: 0.9rem; margin-bottom: 2rem; }
    .badge {
      display: inline-block;
      padding: 0.2rem 0.6rem;
      border-radius: 3px;
      font-size: 0.8rem;
      font-weight: bold;
      margin-bottom: 1rem;
      background: ${isKnown ? "var(--vscode-badge-background)" : "var(--vscode-inputValidation-warningBackground)"};
      color: ${isKnown ? "var(--vscode-badge-foreground)" : "var(--vscode-inputValidation-warningForeground)"};
    }
    .status { font-size: 0.95rem; color: var(--vscode-descriptionForeground); }
    /* Every table lives in one of these. The cells are no-wrap so a row reads
       as one line, which means a table is as wide as its widest row wants to
       be: thirteen columns for a GRIB message, four of them free text, and a
       center name that is WMO's own wording at up to 82 characters. Without a
       container that row pushed the whole page sideways and moved the render
       panel and the headings with it. Now it scrolls inside the table and the
       page around it does not move. (No backticks in here - this whole block
       is a template literal.) */
    .table-scroll { overflow-x: auto; max-width: 100%; }
    /* A table too wide for the page takes the focus to scroll by keyboard
       (#1059), and shows it as every control does. */
    .table-scroll:focus-visible { ${FOCUS_RING_CSS} }
    table { border-collapse: collapse; font-size: 0.85rem; width: 100%; }
    th, td { text-align: left; padding: 0.3rem 0.6rem; border-bottom: 1px solid var(--vscode-panel-border); white-space: nowrap; }
    th { color: var(--vscode-descriptionForeground); font-weight: 600; }
    /* A message that can't be drawn says why in its row. The
       sentence wraps there, so one such row does not push every column of
       the table to the right. The minimum keeps a wide table from squeezing
       it to one word per line. */
    td.render-cell .render-na, td.render-cell .contents-reason { white-space: normal; min-width: 16em; max-width: 22em; }
    td.render-cell .contents-reason, .contents-reason { color: var(--vscode-descriptionForeground); font-size: 0.8rem; }
    ${NOT_DRAWN_CSS}
    /* The copy of a table's column headers that stays under the head while
       the table scrolls (#1716). The page's script places it and sizes its
       columns to the table's. It can't be selected, so copying the page
       gives the header row once. */
    .stuck-cols {
      position: fixed;
      z-index: 1;
      overflow: hidden;
      background: var(--vscode-editor-background);
      user-select: none;
    }
    .stuck-cols table { table-layout: fixed; width: auto; }
    .stuck-cols th { box-sizing: border-box; }
    .visually-hidden {
      position: absolute; width: 1px; height: 1px; padding: 0; margin: -1px;
      overflow: hidden; clip: rect(0, 0, 0, 0); white-space: nowrap; border: 0;
    }
    /* A long attribute value, and a variable's attributes past the first
       three, open in place (#1232). Closed, the cell is the one-line preview
       it was; open, the whole value wraps within the width the preview had,
       so no column moves. */
    details.long-value, details.more-attrs { display: inline-block; vertical-align: top; }
    details.long-value > summary, details.more-attrs > summary { cursor: pointer; }
    details.long-value > summary:focus-visible, details.more-attrs > summary:focus-visible {
      ${FOCUS_RING_CSS}
    }
    details.long-value:not([open]) .long-value-less { display: none; }
    /* Open, the preview stays in the layout, unseen, so the cell keeps the
       width it had closed. The whole value is zero wide of its own and fills
       the cell instead of asking for more; opening a long value then moves no
       column (#1390). */
    details.long-value[open] .long-value-preview {
      display: block; height: 0; overflow: hidden; visibility: hidden;
    }
    /* The closed preview wraps inside its column, so a long value gives the
       table the width of the other columns and not its own (#1677). Without
       this the cell is no-wrap and as wide as 120 characters, and the whole
       table scrolls sideways for it. */
    .long-value-preview { white-space: normal; overflow-wrap: anywhere; }
    .long-value-cut { color: var(--vscode-descriptionForeground); }
    .long-value-less { color: var(--vscode-textLink-foreground); }
    ${STRING_LIST_CSS}
    .long-value-full { white-space: pre-wrap; overflow-wrap: anywhere; width: 0; min-width: 100%; margin-top: 0.25rem; }
    /* Inline, so the "+N more" lines size against the cell, not the summary.
       Zero wide with min-width 100%, they wrap inside the column instead of
       widening it (#1428). The summary is inline too, or its list-item box
       would break the line and drop "+N more" below the attributes; the
       marker is drawn by hand. */
    details.more-attrs { display: inline; }
    details.more-attrs > summary { display: inline; }
    details.more-attrs > summary::before { content: ${codiconContent("chevron-right")}; ${CODICON_FONT_CSS} margin-right: 0.15em; }
    details.more-attrs[open] > summary::before { content: ${codiconContent("chevron-down")}; }
    details.more-attrs > div { margin-top: 0.15rem; width: 0; min-width: 100%; overflow-wrap: anywhere; white-space: normal; }
    /* Chromium before 131, which the older VS Code releases down to the 1.85
       floor run, lays a details element out as one box whatever its
       display, so the open lines took the summary's width, about 60 px
       (#1877). With display: contents there is no such box, and the summary
       and lines lay out in the cell as they do inline on a newer Chromium.
       Chromium 131 added ::details-content and details display support
       together, so the one tells the other. */
    @supports not selector(::details-content) {
      details.more-attrs { display: contents; }
    }
    /* An open value makes its row tall; keep the row's name beside its top. */
    tr:has(details[open]) > td { vertical-align: top; }
    .header-dump { margin-top: 1rem; }
    .dump-label { font-size: 0.8rem; color: var(--vscode-descriptionForeground); margin-bottom: 0.25rem; }
    code { display: block; font-family: var(--vscode-editor-font-family, monospace); font-size: 0.85rem; }
    .ascii { color: var(--vscode-descriptionForeground); margin-top: 0.2rem; }
    input.p1-input {
      width: 4.5rem;
      background: var(--vscode-input-background);
      color: var(--vscode-input-foreground);
      border: 1px solid var(--vscode-input-border, transparent);
      padding: 0.1rem 0.3rem;
      font-family: inherit;
      font-size: inherit;
    }
    input.p1-input:focus-visible {
      ${FOCUS_RING_CSS}
    }
    /* Every button on the dump page takes the theme's secondary button
       colors (#1118): Render and the NetCDF render buttons. */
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
    .render-na { color: var(--vscode-descriptionForeground); font-size: 0.85rem; }
    .render-legend { font-size: 0.75rem; color: var(--vscode-descriptionForeground); }
    .grid-needed { margin: 0.5rem 0 1rem; max-width: 60em; }
    .cant-show { margin-top: 1rem; max-width: 60em; }
    .cant-show h2 { margin-top: 1rem; }
    .cant-show p { margin: 0.4rem 0; }
    .cant-show ul.formats { margin: 0.25rem 0 0.75rem; padding-left: 1.25rem; }
    .cant-show ul.formats li { margin: 0.15rem 0; }
    .cant-show .format-name { font-weight: 600; }
    .cant-show .endings { font-family: var(--vscode-editor-font-family, monospace); font-size: 0.85rem; color: var(--vscode-descriptionForeground); }
    .cant-show .format-note { color: var(--vscode-descriptionForeground); }
    .grid-needed p { margin: 0 0 0.5rem; }
    .grid-needed code { overflow-wrap: anywhere; }
  </style>
</head>
<body>
  <h1>Fieldglass</h1>
  <div class="subtitle">${escapeHtml(filename)}</div>
  <div class="badge">${escapeHtml(label)}</div>
  ${bodyContent}
  ${script}
</body>
</html>`;
}

/** How many folders {@link childStores} looks at. Each look is a few
 *  synchronous file checks, so a folder of thousands (a home directory, a
 *  data archive) is cut off here rather than stalling the window. */
export const MAX_FOLDERS_EXAMINED = 200;

/** The folders directly inside `folder` that are Zarr stores, by name, sorted.
 *
 *  One level only: a folder of stores is the mistake this answers, and a deeper
 *  walk would be slow on a large tree for little more help. Only the first
 *  {@link MAX_FOLDERS_EXAMINED} folders by name are looked at, and `partial`
 *  says when there were more. A folder that cannot be listed has none to offer.
 *  Hidden folders are skipped. */
async function childStores(
  folder: vscode.Uri,
  isStore: (fsPath: string) => boolean,
): Promise<{ stores: string[]; partial: boolean }> {
  let entries: [string, vscode.FileType][];
  try {
    entries = await vscode.workspace.fs.readDirectory(folder);
  } catch {
    return { stores: [], partial: false };
  }
  const folders = entries
    .filter(([n, type]) => (type & vscode.FileType.Directory) !== 0 && !n.startsWith("."))
    .map(([n]) => n)
    .sort();
  return {
    stores: folders
      .slice(0, MAX_FOLDERS_EXAMINED)
      .filter((n) => isStore(vscode.Uri.joinPath(folder, n).fsPath)),
    partial: folders.length > MAX_FOLDERS_EXAMINED,
  };
}
