// An ICON field whose grid's CLAT and CLON are in the same file is drawn
// (#420).
//
// DWD publishes CLAT, CLON and each field as separate files. Joined into one,
// the session pairs the coordinates with the field by the grid's UUID, number,
// reference and point count, and the field is placed like any curvilinear
// grid. Driven through the real addon, the real editor and the real panel.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

import { loadNative } from "../../native";
import { extensionPath, isType, openEditor, openReal, pageNumberOf, provider } from "./real-panel";

const FIXTURES = path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures");

function fixture(name: string): Buffer {
  return Buffer.from(fs.readFileSync(path.join(FIXTURES, name)));
}

suite("An ICON field with its coordinates in the file is drawn (#420)", () => {
  // `message` on a placed ICON field used to throw "Exceeded maximum JSON
  // value count": its grid carried 2 x 542,040 coordinates, past napi's
  // million-value limit. The message list carries the grid's identity
  // instead, and the coordinates stay behind the render calls.
  test("message() on a placed field crosses the addon boundary without its coordinates", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const handle = native.open(fixture("icon_d2_t_2m.grib2"));
    handle.attachGrid(fixture("icon_d2_clat.grib2"));
    handle.attachGrid(fixture("icon_d2_clon.grib2"));
    const info = handle.message(0);
    assert.strictEqual(info.placement, "placed");
    // Its cells as stored are no picture of it (#2083).
    assert.strictEqual(info.supports.sourceView, false);
    assert.strictEqual(info.grid?.kind, "lookup");
    const geometry = (info.grid as unknown as { geometry: Record<string, unknown> }).geometry;
    assert.strictEqual(geometry.kind, "unstructured");
    const text = JSON.stringify(info);
    assert.ok(text.length < 10_000, `a message's info is small, not ${text.length} bytes`);
  });

  test("the field lists as placed, can be picked, and renders", async () => {
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-420-"));
    const file = path.join(dir, "icon_d2_with_grid.grib2");
    fs.writeFileSync(
      file,
      Buffer.concat([fixture("icon_d2_clat.grib2"), fixture("icon_d2_clon.grib2"), fixture("icon_d2_t_2m.grib2")]),
    );
    const editor = await openEditor(p, file);
    try {
      assert.ok(
        !editor.html().includes("Its grid positions are in separate"),
        "no message says its positions are missing",
      );
      assert.match(
        editor.html(),
        /<button type="button" class="inv-draw" data-message-index="2"/,
        "the list offers the field as a drawable row",
      );
      const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 2 }));
      try {
        const ready = await panel.waitSent(isType("gridReady"), 0, "the ICON field's render");
        assert.ok(
          !panel.sent.some((m) => m && m.type === "gridError"),
          `no refusal: ${JSON.stringify(panel.sent.find((m) => m && m.type === "gridError"))}`,
        );
        // Its cells as stored are a list, not a picture (#2083), so it is
        // drawn on a map, sized from its cell count and extent rather than
        // as one row of 542,040 pixels.
        assert.strictEqual(ready.options.projection, "equirectangular");
        assert.deepStrictEqual([ready.width, ready.height], [941, 576]);
        assert.ok(
          !panel.html().includes('<option value="source">'),
          "the picker offers no source view for a list of cells",
        );
        // A page that asks for the source view all the same, as one restored
        // from a state saved on another field would, is drawn on the map.
        const from = panel.sent.length;
        await panel.sendAsPage({
          type: "rerenderRequest",
          page: pageNumberOf(panel.html()),
          seq: 901,
          options: { projection: "source" },
        });
        const asked = await panel.waitSent(
          (m) => m && (m.type === "gridReady" || m.type === "gridError") && m.seq === 901,
          from,
          "the render asked for in the source view",
        );
        assert.strictEqual(asked.type, "gridReady", `no refusal: ${JSON.stringify(asked.error)}`);
        assert.strictEqual(asked.options.projection, "equirectangular");
        // And the picker shows the map it is drawn on, selected.
        const page = await panel.drive([]);
        assert.strictEqual(page.projection, "equirectangular", "the picker shows the map it is drawn in");
        assert.ok(!page.projectionOffers.includes("source"), "and offers no source view");
      } finally {
        panel.dispose();
      }
    } finally {
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  // MeteoSwiss puts its grid's CLAT and CLON in the file of the grid's other
  // constants (#2256): four of the 17 messages of its ICON-CH2 horizontal
  // constants, the CLON and CLAT last, open with every message placed.
  test("MeteoSwiss's constants are placed by the CLAT and CLON in their own file", async () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(path.join(extensionPath(), "..", "crates", "fieldglass", "tests", "fixtures", "icon_ch2_constants.grib2"));
    const handle = native.open(Buffer.from(bytes));
    try {
      assert.strictEqual(handle.count(), 4);
      for (let i = 0; i < handle.count(); i++) {
        const m = handle.messageListing(i);
        assert.strictEqual(m.placement, "placed", `message ${i}`);
        assert.strictEqual(m.unstructuredGrid?.model, "ICON-CH2");
        assert.strictEqual(m.unstructuredGrid?.originatingCentreCode, 215);
      }
    } finally {
      handle.close();
    }
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2256-"));
    const file = path.join(dir, "horizontal_constants.grib2");
    fs.writeFileSync(file, bytes);
    const editor = await openEditor(await provider(), file);
    try {
      assert.ok(!editor.html().includes("Its grid positions are in separate"), "no message says its positions are missing");
      assert.ok(!editor.html().includes('class="grid-needed"'), "no grid is asked for");
    } finally {
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
