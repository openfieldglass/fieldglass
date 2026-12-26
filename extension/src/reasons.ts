// Why a variable, an image or a file can't be drawn, in the words every
// surface shows (#2302, #2389): the list row, the file page, the variable
// picker and the toast.
//
// Each reason says what is true now: it isn't a data field, by design;
// Fieldglass doesn't read it (the values can't be decoded) or doesn't draw it
// (the values have no place on a map); or the file is damaged, or the user can
// fix it. None says "yet" or "in this build". Rust's own prose stays in the
// Details, for a bug report.
//
// No `vscode` import: the render panel's page script reads this module too.

import type { LeftOutCause } from "./api.generated";

/** Where a tracking issue lives. The table of which cause has one is
 *  Rust's (`LeftOutCause::tracking_issue`), so every host links the same. */
export const ISSUES_URL = "https://github.com/openfieldglass/fieldglass/issues/";

/** The address of issue `n`. */
export function issueUrl(n: number): string {
  return `${ISSUES_URL}${Math.trunc(n)}`;
}

/** The marker a row that can't be drawn carries, apart from its reason. */
export const NOT_DRAWN = "Not drawn";

/** What the list says of a variable none of its codes explains, when
 *  nothing more is known. */
export const FALLBACK_REASON = "Fieldglass can't draw this variable.";

/** The same, when the row's Details hold the reader's reason. */
export const FALLBACK_WITH_DETAILS = "Fieldglass can't draw this variable. Details has the reason.";

/** The fallback for a row: it points at Details only when `detail`, that
 *  is, when the Details hold a reason to read (#2389). */
export function fallbackReason(detail: boolean): string {
  return detail ? FALLBACK_WITH_DETAILS : FALLBACK_REASON;
}

/** A name as a reason quotes it. */
function q(name: string): string {
  return `"${name}"`;
}

/** What the host knows of the variable beside its code. */
export interface ReasonContext {
  /** The variable's own dimensions, in order, where the host has them: what
   *  a one-dimensional variable is said to lie along. */
  dims?: ReadonlyArray<{ name: string; length: number }>;
  /** The format token (`zarr`, `netcdf`, `geotiff`), where it changes the
   *  words: Fieldglass reads 16-bit floats in an HDF5 file but not in a Zarr
   *  store, and only a GeoTIFF's samples are called mixed or complex. */
  format?: string;
  /** Whether the row's Details hold the reader's reason, which the fallback
   *  for a code this build doesn't know may then point at. */
  detail?: boolean;
}

/** Compressors, by the names the readers give them (case ignored): a codec
 *  named here is "compressed with", any other is a filter. */
const COMPRESSORS = new Set([
  "bz2", "bzip2", "lz4", "lzma", "xz", "lzf", "lerc", "zfp", "sz", "sz3",
  "jpeg2000", "jpeg-xl", "jpegxl", "jpeg", "webp", "brotli", "snappy", "zopfli",
  "blosc", "zstd", "gzip", "zlib", "deflate", "szip", "packbits", "lzw", "ccitt",
  "thunderscan", "jbig", "sgi", "old-style",
]);

/** Whether `codec` names a compression rather than a filter. A TIFF's
 *  `compression <n>` is one, an HDF5 `filter <n>` is not. */
function isCompression(codec: string): boolean {
  // A TIFF names its compression with a qualifier (`CCITT Group 4`), so the
  // first word is the one looked up.
  const head = codec.toLowerCase().split(/[\s(]/, 1)[0];
  return /^compression \d+$/.test(codec) || COMPRESSORS.has(codec.toLowerCase()) || COMPRESSORS.has(head);
}

/** Whether a dtype, as a container spells it, is a 16-bit float. */
function isFloat16(dtype: string): boolean {
  return /^[<>|=]?f2$/.test(dtype) || dtype === "float16";
}

/** What a GeoTIFF's samples are, where its type is too long for a row
 *  (#2537): bands of different types, or complex numbers. Read off the shape
 *  of the words the GeoTIFF reader gives for the type; the Electron tests hold
 *  both shapes over real files. `null` unless `ctx.format` is `geotiff`:
 *  another reader can pass on a type name a file made up, so the words alone
 *  don't say whose they are (#2574). */
function sampleKind(dtype: string, ctx: ReasonContext): "mixed sample types" | "complex values" | null {
  if (ctx.format !== "geotiff") return null;
  if (dtype.startsWith("mixed samples: ")) return "mixed sample types";
  if (/^\d+-bit complex (signed integer|floating point)( \(|$)/.test(dtype)) return "complex values";
  return null;
}

/** The type a row's Details give in full, because {@link causeReason} only
 *  says what kind it is (#2537), else `null`. */
export function typeInFull(cause: LeftOutCause, ctx: ReasonContext = {}): string | null {
  return cause.code === "unsupported_dtype" && sampleKind(cause.dtype, ctx) ? cause.dtype : null;
}

/** Whether an `imagery` code's kind is one TIFF defines as color, rather
 *  than a photometric interpretation it names only by number. */
function colorKnown(kind: string): boolean {
  return !/^photometric interpretation /.test(kind);
}

/** The reason a list row and a file-page cell give for `cause`: one plain
 *  sentence, ending in a period. A coordinate listed under the list's
 *  Coordinates shows none, since its place says what it is; that is the
 *  caller's to leave out. */
export function causeReason(cause: LeftOutCause, ctx: ReasonContext = {}): string {
  switch (cause.code) {
    case "imagery":
      // A photometric interpretation TIFF doesn't define may not be color,
      // and its number leaves no room in a row for the rest.
      return colorKnown(cause.kind)
        ? `A color image (${cause.kind}), not a data field, so Fieldglass doesn't draw it.`
        : `An image (${cause.kind}), not a data field.`;
    case "unsupported_codec": {
      const codec = cause.codec;
      if (isCompression(codec)) return `Compressed with ${codec}, which Fieldglass doesn't read.`;
      const filter = /^filter \d+$/.test(codec) ? codec : `the ${q(codec)} filter`;
      return `Stored with ${filter}, which Fieldglass doesn't read.`;
    }
    case "rectilinear_chunks":
      return "Uses uneven (rectilinear) chunks, which Fieldglass doesn't read.";
    case "virtual_dataset":
      return "A virtual dataset, which HDF5 builds from other datasets and Fieldglass doesn't read.";
    case "external_storage":
      return "Stored in a separate file, which Fieldglass doesn't read.";
    case "unsupported":
      return "Stored in a way Fieldglass doesn't read.";
    case "unsupported_dtype": {
      if (cause.dtype === "compound") {
        return "Holds compound values (records with several parts), which Fieldglass doesn't read.";
      }
      if (isFloat16(cause.dtype) && ctx.format === "zarr") {
        return "Holds 16-bit floats, which Fieldglass doesn't read in Zarr stores.";
      }
      const samples = sampleKind(cause.dtype, ctx);
      if (samples) return `Holds ${samples}, which Fieldglass doesn't read.`;
      return `Holds values of type ${q(cause.dtype)}, which Fieldglass doesn't read.`;
    }
    case "text":
      return "Holds text, not numbers.";
    case "coordinate": {
      const along = ctx.dims?.[0]?.name;
      return along != null
        ? `The positions along ${q(along)}, which put the other variables on the map.`
        : "Positions along a dimension, which put the other variables on the map.";
    }
    case "grid_coordinate":
      return `The ${cause.axis === "longitude" ? "longitudes" : "latitudes"} of the ${q(cause.of)} grid.`;
    case "too_few_dimensions": {
      if (cause.rank === 0) return "A single value, so there is no map to draw.";
      const dim = ctx.dims?.length === 1 ? ctx.dims[0] : undefined;
      if (dim) {
        const values = dim.length === 1 ? "1 value" : `${dim.length.toLocaleString("en-US")} values`;
        return `${values} along ${q(dim.name)}, one dimension. A map needs two.`;
      }
      return "Values along one dimension. A map needs two.";
    }
    case "dimension_clash":
      return `Its ${q(cause.dimension)} dimension has ${cause.length.toLocaleString("en-US")} values, but `
        + `${q(cause.dimension)} has ${cause.otherLength.toLocaleString("en-US")} in ${q(cause.other)}, `
        + "so Fieldglass can't line them up.";
    case "unreadable_metadata":
      return "Fieldglass couldn't read its metadata.";
    case "unreadable_document":
      // A v3 array read from the root's consolidated metadata has no
      // zarr.json of its own, only its entry in the root's (#2511).
      if (cause.document === "consolidated_metadata") {
        return "Fieldglass couldn't read its entry in the store's consolidated metadata (zarr.json).";
      }
      return `Fieldglass couldn't read its metadata (${cause.document}).`;
    default:
      return fallbackReason(ctx.detail === true);
  }
}

/** What the variable picker says beside a variable it can't draw, inside
 *  the brackets after its name: `bz2, not read`, `color image, not drawn`. */
export function pickerNote(cause: LeftOutCause, ctx: ReasonContext = {}): string {
  switch (cause.code) {
    case "imagery":
      return colorKnown(cause.kind) ? "color image, not drawn" : "image, not drawn";
    case "unsupported_codec":
      return `${cause.codec}, not read`;
    case "rectilinear_chunks":
      return "uneven chunks, not read";
    case "virtual_dataset":
      return "virtual dataset, not read";
    case "external_storage":
      return "separate file, not read";
    case "unsupported_dtype":
      if (cause.dtype === "compound") return "compound values, not read";
      if (isFloat16(cause.dtype)) return "16-bit floats, not read";
      return `${sampleKind(cause.dtype, ctx) ?? `type ${q(cause.dtype)}`}, not read`;
    case "unreadable_metadata":
      return "metadata not read";
    case "unreadable_document":
      // A `.zmetadata`, or a v3 root's `consolidated_metadata`, holds every
      // array's metadata, and only this one's entry in it was not read
      // (#2469, #2511).
      if (cause.document === ".zmetadata") return ".zmetadata entry not read";
      if (cause.document === "consolidated_metadata") return "consolidated entry not read";
      return `${cause.document} not read`;
    case "text":
      return "text, not drawn";
    default:
      return "not read";
  }
}

/** The tooltip on a picker entry that can't be drawn: the reason, the
 *  tracking issue where one exists, and the reader's own words. The picker
 *  can hold no link, so the issue is named by its address (#2389). */
export function pickerTooltip(
  cause: LeftOutCause,
  reason: string,
  trackingIssue: number | null | undefined,
  ctx: ReasonContext = {},
): string {
  const issue = trackingIssue != null ? ` Tracked in issue #${trackingIssue}: ${issueUrl(trackingIssue)}` : "";
  return `${causeReason(cause, ctx)}${issue}\n${reason}`;
}

/** Why a variable or array is no map, in a toast: what follows its name, as
 *  `[one, many]` for one or several. Shorter than {@link causeReason}, since
 *  a toast names several; the reader's prose stays in Details. `safe` makes
 *  a name from the file safe to show in a toast. */
export function toastClause(
  cause: LeftOutCause,
  safe: (name: string) => string = (n) => n,
  ctx: ReasonContext = {},
): [string, string] {
  switch (cause.code) {
    case "text":
      return ["holds text, not numbers", "hold text, not numbers"];
    case "unsupported_dtype": {
      if (isFloat16(cause.dtype)) {
        return ["holds 16-bit floats, which Fieldglass doesn't read in Zarr stores",
          "hold 16-bit floats, which Fieldglass doesn't read in Zarr stores"];
      }
      const samples = sampleKind(cause.dtype, ctx);
      return samples
        ? [`holds ${samples}, which Fieldglass doesn't read`, `hold ${samples}, which Fieldglass doesn't read`]
        : ["holds values Fieldglass doesn't read", "hold values Fieldglass doesn't read"];
    }
    case "dimension_clash":
      return [
        `gives its "${safe(cause.dimension)}" dimension a different length from "${safe(cause.other)}"`,
        `give their "${safe(cause.dimension)}" dimension a different length from "${safe(cause.other)}"`,
      ];
    case "rectilinear_chunks":
      return [
        "uses uneven (rectilinear) chunks, which Fieldglass doesn't read",
        "use uneven (rectilinear) chunks, which Fieldglass doesn't read",
      ];
    case "virtual_dataset":
      return [
        "is a virtual dataset, which Fieldglass doesn't read",
        "are virtual datasets, which Fieldglass doesn't read",
      ];
    case "external_storage":
      return [
        "is stored in a separate file, which Fieldglass doesn't read",
        "are stored in separate files, which Fieldglass doesn't read",
      ];
    case "unsupported":
      return ["is stored in a way Fieldglass doesn't read", "are stored in a way Fieldglass doesn't read"];
    case "unreadable_metadata":
    case "unreadable_document":
      return ["has metadata Fieldglass couldn't read", "have metadata Fieldglass couldn't read"];
    case "too_few_dimensions":
      return cause.rank === 0
        ? ["is a single value", "are single values"]
        : ["has only one dimension", "have only one dimension"];
    case "coordinate":
      return [
        "is a coordinate, the positions along a dimension",
        "are coordinates, the positions along the dimensions",
      ];
    case "grid_coordinate":
      return [
        "holds the latitudes or longitudes of another variable's grid",
        "hold the latitudes or longitudes of other variables' grids",
      ];
    case "unsupported_codec":
      return ["uses a codec Fieldglass doesn't read", "use codecs Fieldglass doesn't read"];
    case "imagery":
      return colorKnown(cause.kind)
        ? ["is a color image, not a data field", "are color images, not data fields"]
        : ["is an image, not a data field", "are images, not data fields"];
    default:
      return ["can't be drawn as a map", "can't be drawn as a map"];
  }
}

/** What a page says when nothing in its file or store can be drawn, and the
 *  variable picker's one entry then. */
export function nothingDrawable(store = false): string {
  return `Nothing in this ${store ? "store" : "file"} can be drawn as a map. The list says why for each one.`;
}
export const NOTHING_TO_DRAW_ENTRY = "Nothing to draw";
