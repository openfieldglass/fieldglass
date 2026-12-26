// Every reason the readers' codes are worded into (#2302, #2389): each says
// what is true now, so none says "yet" or "in this build", and each is one
// sentence a list row can hold.

import * as assert from "assert";

import type { LeftOutCause } from "../../api.generated";
import {
  causeReason,
  FALLBACK_REASON,
  fallbackReason,
  issueUrl,
  nothingDrawable,
  NOTHING_TO_DRAW_ENTRY,
  pickerNote,
  pickerTooltip,
  toastClause,
  typeInFull,
} from "../../reasons";
import { heldPairText } from "../../webview/render-panel/shared";

/** One cause of every code, and a code a later reader may add. */
const CAUSES: LeftOutCause[] = [
  { code: "imagery", kind: "RGB" },
  { code: "imagery", kind: "photometric interpretation 32844" },
  { code: "unsupported_codec", codec: "bz2" },
  { code: "unsupported_codec", codec: "delta" },
  { code: "unsupported_codec", codec: "filter 32001" },
  { code: "unsupported_codec", codec: "compression 34887" },
  { code: "unsupported_codec", codec: "LERC" },
  { code: "rectilinear_chunks" },
  { code: "virtual_dataset" },
  { code: "external_storage" },
  { code: "unsupported" },
  { code: "unsupported_dtype", dtype: "compound" },
  { code: "unsupported_dtype", dtype: "<f2" },
  { code: "unsupported_dtype", dtype: "|V8" },
  { code: "unsupported_dtype", dtype: "12-bit unsigned integer" },
  { code: "unsupported_dtype", dtype: "mixed samples: 8-bit unsigned integer, 16-bit signed integer" },
  { code: "unsupported_dtype", dtype: "64-bit complex floating point (two 32-bit parts)" },
  { code: "text" },
  { code: "coordinate" },
  { code: "grid_coordinate", axis: "latitude", of: "tas" },
  { code: "grid_coordinate", axis: "longitude", of: "tas" },
  { code: "too_few_dimensions", rank: 0 },
  { code: "too_few_dimensions", rank: 1 },
  { code: "dimension_clash", dimension: "x", length: 360, other: "tas", otherLength: 720 },
  { code: "unreadable_metadata" },
  { code: "unreadable_document", document: "zarr.json" },
  { code: "unreadable_document", document: "consolidated_metadata" },
  { code: "from_the_future" } as unknown as LeftOutCause,
];

const STALE = /\byet\b|in this build|\bdecode|\bsupport|\bplace\b|turn into/i;

suite("Reasons say what is true now (#2389)", () => {
  test("no reason on any surface says yet, this build, decode or support", () => {
    const said: string[] = [];
    for (const cause of CAUSES) {
      for (const format of [undefined, "zarr", "netcdf", "geotiff"]) {
        said.push(causeReason(cause, { format, dims: [{ name: "time", length: 365 }] }));
        said.push(causeReason(cause, { format }));
      }
      said.push(pickerNote(cause), ...toastClause(cause));
      said.push(pickerTooltip(cause, "", 2074).split("\n")[0]);
    }
    said.push(nothingDrawable(), nothingDrawable(true), NOTHING_TO_DRAW_ENTRY, FALLBACK_REASON, fallbackReason(true));
    said.push(heldPairText([false, true], ["UGRD", "VGRD"]), heldPairText([true, true], ["UGRD", "VGRD"]));
    for (const s of said) assert.doesNotMatch(s, STALE, s);
  });

  test("each list-row reason is one sentence, short enough for a row", () => {
    for (const cause of CAUSES) {
      // As a GeoTIFF's, whose long types are the ones a row can't quote.
      const s = causeReason(cause, { format: "geotiff", dims: [{ name: "time", length: 365 }] });
      assert.match(s, /^[A-Z0-9"].*\.$/, s);
      // The table's longest (a virtual dataset) is 85; a dimension clash
      // quotes three names from the file, so it is left out of the cap.
      if (cause.code !== "dimension_clash") assert.ok(s.length <= 90, `${s.length}: ${s}`);
    }
  });

  test("the table's sentences, word for word", () => {
    const cases: [LeftOutCause, string, Parameters<typeof causeReason>[1]?][] = [
      [{ code: "imagery", kind: "RGB" }, "A color image (RGB), not a data field, so Fieldglass doesn't draw it."],
      [{ code: "unsupported_codec", codec: "bz2" }, "Compressed with bz2, which Fieldglass doesn't read."],
      [{ code: "unsupported_codec", codec: "CCITT Group 4" }, "Compressed with CCITT Group 4, which Fieldglass doesn't read."],
      [{ code: "unsupported_codec", codec: "delta" }, 'Stored with the "delta" filter, which Fieldglass doesn\'t read.'],
      [{ code: "rectilinear_chunks" }, "Uses uneven (rectilinear) chunks, which Fieldglass doesn't read."],
      [{ code: "unsupported" }, "Stored in a way Fieldglass doesn't read."],
      // What libhdf5 does that Fieldglass doesn't (#2444).
      [{ code: "virtual_dataset" }, "A virtual dataset, which HDF5 builds from other datasets and Fieldglass doesn't read."],
      [{ code: "external_storage" }, "Stored in a separate file, which Fieldglass doesn't read."],
      [{ code: "unsupported_dtype", dtype: "compound" }, "Holds compound values (records with several parts), which Fieldglass doesn't read."],
      [{ code: "unsupported_dtype", dtype: "<f2" }, "Holds 16-bit floats, which Fieldglass doesn't read in Zarr stores.", { format: "zarr" }],
      // A GeoTIFF's type is its samples' size and format in words (#2470).
      [
        { code: "unsupported_dtype", dtype: "12-bit unsigned integer" },
        'Holds values of type "12-bit unsigned integer", which Fieldglass doesn\'t read.',
        { format: "geotiff" },
      ],
      [
        { code: "unsupported_dtype", dtype: "mixed samples: 8-bit unsigned integer, 16-bit signed integer" },
        "Holds mixed sample types, which Fieldglass doesn't read.",
        { format: "geotiff" },
      ],
      [
        { code: "unsupported_dtype", dtype: "32-bit complex signed integer (two 16-bit parts)" },
        "Holds complex values, which Fieldglass doesn't read.",
        { format: "geotiff" },
      ],
      [{ code: "text" }, "Holds text, not numbers."],
      [{ code: "coordinate" }, 'The positions along "lat", which put the other variables on the map.', { dims: [{ name: "lat", length: 3 }] }],
      [{ code: "grid_coordinate", axis: "latitude", of: "tas" }, 'The latitudes of the "tas" grid.'],
      [{ code: "too_few_dimensions", rank: 0 }, "A single value, so there is no map to draw."],
      [{ code: "too_few_dimensions", rank: 1 }, '365 values along "time", one dimension. A map needs two.', { dims: [{ name: "time", length: 365 }] }],
      [
        { code: "dimension_clash", dimension: "x", length: 360, other: "tas", otherLength: 720 },
        'Its "x" dimension has 360 values, but "x" has 720 in "tas", so Fieldglass can\'t line them up.',
      ],
      [{ code: "unreadable_metadata" }, "Fieldglass couldn't read its metadata."],
      [{ code: "unreadable_document", document: "zarr.json" }, "Fieldglass couldn't read its metadata (zarr.json)."],
      [{ code: "unreadable_document", document: ".zarray" }, "Fieldglass couldn't read its metadata (.zarray)."],
      [{ code: "unreadable_document", document: ".zmetadata" }, "Fieldglass couldn't read its metadata (.zmetadata)."],
      [
        { code: "unreadable_document", document: "consolidated_metadata" },
        "Fieldglass couldn't read its entry in the store's consolidated metadata (zarr.json).",
      ],
      // A photometric interpretation TIFF doesn't define may not be color.
      [
        { code: "imagery", kind: "photometric interpretation 32844" },
        "An image (photometric interpretation 32844), not a data field.",
      ],
      [{ code: "from_the_future" } as unknown as LeftOutCause, "Fieldglass can't draw this variable."],
      // Pointing at Details only when they hold the reader's reason.
      [{ code: "from_the_future" } as unknown as LeftOutCause, "Fieldglass can't draw this variable. Details has the reason.", { detail: true }],
      [{ code: "grid_coordinate", axis: "longitude", of: "tas" }, 'The longitudes of the "tas" grid.'],
    ];
    for (const [cause, want, ctx] of cases) assert.strictEqual(causeReason(cause, ctx), want);
    assert.strictEqual(pickerNote({ code: "imagery", kind: "RGB" }), "color image, not drawn");
    assert.strictEqual(pickerNote({ code: "imagery", kind: "photometric interpretation 32844" }), "image, not drawn");
    assert.strictEqual(pickerNote({ code: "unreadable_document", document: ".zarray" }), ".zarray not read");
    assert.strictEqual(pickerNote({ code: "unreadable_document", document: ".zmetadata" }), ".zmetadata entry not read");
    assert.strictEqual(
      pickerNote({ code: "unreadable_document", document: "consolidated_metadata" }),
      "consolidated entry not read",
    );
    assert.strictEqual(pickerNote({ code: "unreadable_document", document: "zarr.json" }), "zarr.json not read");
    assert.deepStrictEqual(toastClause({ code: "imagery", kind: "photometric interpretation 9" }), [
      "is an image, not a data field",
      "are images, not data fields",
    ]);
    assert.strictEqual(pickerNote({ code: "unsupported_codec", codec: "bz2" }), "bz2, not read");
    assert.strictEqual(pickerNote({ code: "virtual_dataset" }), "virtual dataset, not read");
    assert.strictEqual(pickerNote({ code: "external_storage" }), "separate file, not read");
    assert.deepStrictEqual(toastClause({ code: "external_storage" }), [
      "is stored in a separate file, which Fieldglass doesn't read",
      "are stored in separate files, which Fieldglass doesn't read",
    ]);
    assert.deepStrictEqual(toastClause({ code: "virtual_dataset" }), [
      "is a virtual dataset, which Fieldglass doesn't read",
      "are virtual datasets, which Fieldglass doesn't read",
    ]);
    assert.strictEqual(pickerNote({ code: "unsupported_dtype", dtype: "12-bit unsigned integer" }), 'type "12-bit unsigned integer", not read');
    assert.strictEqual(nothingDrawable(), "Nothing in this file can be drawn as a map. The list says why for each one.");
    assert.strictEqual(nothingDrawable(true), "Nothing in this store can be drawn as a map. The list says why for each one.");
    assert.strictEqual(heldPairText([false, true], ["UGRD", "VGRD"]), 'Arrows hidden: this file has no "VGRD" at this step.');
    assert.strictEqual(heldPairText([true, false], ["UGRD", "VGRD"]), 'Arrows hidden: this file has no "UGRD" at this step.');
    assert.strictEqual(heldPairText([true, true], ["UGRD", "VGRD"]), 'Arrows hidden: this file has no "UGRD" or "VGRD" at this step.');
  });

  test("a GeoTIFF's mixed and complex types are named by their kind, and given in full apart (#2537)", () => {
    const mixed = "Holds mixed sample types, which Fieldglass doesn't read.";
    const complex = "Holds complex values, which Fieldglass doesn't read.";
    // Every shape `Ifd::sample_words` gives the two.
    const shapes: [string, string][] = [
      ["mixed samples: 8-bit unsigned integer, 16-bit signed integer", mixed],
      ["mixed samples: 32-bit complex floating point (two 16-bit parts), 8-bit unsigned integer", mixed],
      ["mixed samples: sample format 7, 8-bit unsigned integer, and 3 other types", mixed],
      ["32-bit complex signed integer (two 16-bit parts)", complex],
      ["128-bit complex floating point (two 64-bit parts)", complex],
      // An odd or empty size has no two parts to name.
      ["33-bit complex signed integer", complex],
      ["0-bit complex floating point", complex],
    ];
    for (const [dtype, want] of shapes) {
      const cause: LeftOutCause = { code: "unsupported_dtype", dtype };
      assert.strictEqual(causeReason(cause, { format: "geotiff" }), want, dtype);
      assert.strictEqual(typeInFull(cause, { format: "geotiff" }), dtype);
    }
    const [m, , , c] = shapes.map(([dtype]): LeftOutCause => ({ code: "unsupported_dtype", dtype }));
    const tiff = { format: "geotiff" };
    assert.strictEqual(pickerNote(m, tiff), "mixed sample types, not read");
    assert.strictEqual(pickerNote(c, tiff), "complex values, not read");
    assert.deepStrictEqual(toastClause(m, undefined, tiff), [
      "holds mixed sample types, which Fieldglass doesn't read",
      "hold mixed sample types, which Fieldglass doesn't read",
    ]);
    assert.deepStrictEqual(toastClause(c, undefined, tiff), [
      "holds complex values, which Fieldglass doesn't read",
      "hold complex values, which Fieldglass doesn't read",
    ]);
    // Other types, and other readers' spellings of complex ones, keep their row.
    for (const dtype of ["12-bit unsigned integer", "8-bit data of undefined format", "<c8", "complex64", "compound"]) {
      assert.strictEqual(typeInFull({ code: "unsupported_dtype", dtype }, tiff), null, dtype);
    }
    assert.strictEqual(typeInFull({ code: "text" }, tiff), null);
  });

  // A Zarr v3 array's unknown `data_type` reaches the cause as it is written,
  // so it can spell a type as the GeoTIFF reader does (#2574).
  test("another reader's type in the GeoTIFF reader's words is quoted (#2574)", () => {
    for (const dtype of ["64-bit complex floating point", "mixed samples: a"]) {
      const cause: LeftOutCause = { code: "unsupported_dtype", dtype };
      for (const format of ["zarr", "netcdf", undefined]) {
        const ctx = { format };
        const where = `${dtype} in ${format}`;
        assert.strictEqual(causeReason(cause, ctx), `Holds values of type "${dtype}", which Fieldglass doesn't read.`, where);
        assert.strictEqual(typeInFull(cause, ctx), null, where);
        assert.strictEqual(pickerNote(cause, ctx), `type "${dtype}", not read`, where);
        assert.deepStrictEqual(toastClause(cause, undefined, ctx), [
          "holds values Fieldglass doesn't read",
          "hold values Fieldglass doesn't read",
        ], where);
      }
      // With no context at all, too.
      assert.strictEqual(typeInFull(cause), null, dtype);
      assert.strictEqual(pickerNote(cause), `type "${dtype}", not read`, dtype);
      assert.strictEqual(toastClause(cause)[0], "holds values Fieldglass doesn't read", dtype);
    }
  });

  test("the picker's tooltip names a tracking issue by its address, since it can hold no link", () => {
    const tip = pickerTooltip({ code: "rectilinear_chunks" }, "chunk grid \"rectilinear\" is not read", 2074);
    assert.strictEqual(
      tip,
      "Uses uneven (rectilinear) chunks, which Fieldglass doesn't read. Tracked in issue #2074: "
        + `${issueUrl(2074)}\nchunk grid "rectilinear" is not read`,
    );
    assert.ok(!pickerTooltip({ code: "text" }, "r", null).includes("issue"));
  });
});
