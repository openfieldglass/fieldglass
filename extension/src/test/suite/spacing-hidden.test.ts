// The fields that are usable only while their toggle is on are dimmed in
// place while it is off, keeping their values (#1260, #2685). The rule was
// once styled for the graticule spacing and the Bounds fields only, so the
// contour interval box looked live with Contours unticked; every control now
// takes it from one function (controlStates, #1054). They were hidden until
// #2685, which moved the rows under them on every toggle. Read through the
// real panel's layout.

import * as assert from "assert";
import * as path from "path";

import { extensionPath, isType, openEditor, openReal, type PageState, provider } from "./real-panel";

const FIXTURE = () => path.join(extensionPath(), "src", "test", "fixtures", "regular_latlon_surface.grib2");

/** Whether each toggle's own fields are dimmed. */
function dims(state: PageState) {
  const d = state.dependents;
  return {
    graticule: d["graticule-dep"]?.dimmed,
    contours: d["contour-dep"]?.dimmed,
    bounds: d["bounds-manual-fields"]?.dimmed,
    range: d["range-manual-fields"]?.dimmed,
  };
}

suite("Toggle-dependent fields dim with their toggle, keeping their values (#1260, #2685)", () => {
  test("contour interval, graticule spacing and the Bounds fields follow their toggles", async () => {
    const p = await provider();
    const editor = await openEditor(p, FIXTURE());
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      let state = await panel.drive([]);
      // On screen whatever the toggles say (Bounds shows on the lat/lon
      // warps only, below).
      const onScreen = { "graticule-spacing-label": "visible", "contour-interval-label": "visible", "contours-only-label": "visible" };
      const { "bounds-manual-fields": _bounds, ...rest } = state.fieldVisibility;
      assert.deepStrictEqual(rest, onScreen);
      assert.deepStrictEqual(dims(state), { graticule: true, contours: true, bounds: true, range: true }, "every toggle off: dimmed");

      // A value set while on is kept, and shown, while off.
      state = await panel.drive([{ id: "overlay-contours", checked: true }, { id: "contour-interval", value: 7 }]);
      assert.deepStrictEqual(dims(state), { graticule: true, contours: false, bounds: true, range: true }, "Contours on");
      state = await panel.drive([{ id: "overlay-contours", checked: false }]);
      assert.deepStrictEqual(dims(state), { graticule: true, contours: true, bounds: true, range: true }, "Contours off again");
      assert.strictEqual((await panel.controls())["contour-interval"], "7", "the interval is kept while dimmed");
      assert.strictEqual(state.dependents["contour-dep"]?.tabbable, 0, "Tab passes over it");
      state = await panel.drive([{ id: "overlay-contours", checked: true }]);
      assert.strictEqual((await panel.controls())["contour-interval"], "7", "and back when on");
      assert.strictEqual(state.dependents["contour-dep"]?.tabbable, 2, "interval and only");
      state = await panel.drive([{ id: "overlay-contours", checked: false }, { id: "contour-interval", value: "" }]);

      // "only" hides the raster, so with Contours off it must not (#1265): the
      // map would be blank. Unticking Contours brings the raster back, and
      // ticking "only" with Contours off does nothing to it.
      state = await panel.drive([
        { id: "overlay-contours", checked: true },
        { id: "contours-only", checked: true },
      ]);
      assert.strictEqual(state.canvasVisibility, "hidden", "Contours and only: the raster is hidden");
      state = await panel.drive([{ id: "overlay-contours", checked: false }]);
      assert.strictEqual(state.canvasVisibility, "visible", "Contours unticked: the raster is back");
      state = await panel.drive([{ id: "contours-only", checked: false }]);
      state = await panel.drive([{ id: "contours-only", checked: true }]);
      assert.strictEqual(state.canvasVisibility, "visible", "only ticked with Contours off");
      state = await panel.drive([{ id: "overlay-contours", checked: true }]);
      assert.strictEqual(state.canvasVisibility, "hidden", "Contours ticked again with only still ticked");
      state = await panel.drive([
        { id: "contours-only", checked: false },
        { id: "overlay-contours", checked: false },
      ]);

      state = await panel.drive([{ id: "overlay-graticule", checked: true }]);
      assert.strictEqual(dims(state).graticule, false, "Graticule on");
      // A tab switch reloads the page from its saved state, which keeps the
      // Graticule toggle under its layers (#1530).
      let from = panel.sent.length;
      await panel.hideShow();
      await panel.waitSent(isType("gridReady"), from, "the render after a hide and show");
      state = await panel.drive([]);
      assert.strictEqual(dims(state).graticule, false, "Graticule on, shown again");
      state = await panel.drive([{ id: "overlay-graticule", checked: false }]);
      from = panel.sent.length;
      await panel.hideShow();
      await panel.waitSent(isType("gridReady"), from, "the render after a second hide and show");
      state = await panel.drive([]);
      assert.strictEqual(dims(state).graticule, true, "Graticule off, shown again");
      // Bounds is a row of the lat/lon warps only.
      from = panel.sent.length;
      await panel.drive([{ id: "picker-projection", value: "equirectangular" }]);
      await panel.waitSent(isType("gridReady"), from, "the render on equirectangular");
      state = await panel.drive([]);
      assert.strictEqual(state.fieldVisibility["bounds-manual-fields"], "visible", "Bounds on equirectangular");
      assert.strictEqual(dims(state).bounds, true, "Bounds Auto");
      // While Auto the fields show the window drawn, read-only, out of the
      // Tab order, and can still be selected and copied (#2685).
      const auto = await panel.controls();
      assert.ok(auto["bounds-lat-min"] !== "" && auto["bounds-lon-max"] !== "", `Auto shows the window drawn: ${auto["bounds-lat-min"]}, ${auto["bounds-lon-max"]}`);
      assert.strictEqual(state.dependents["bounds-manual-fields"]?.tabbable, 0, "Tab passes over them");
      state = await panel.drive([{ selector: 'input[name="bounds-mode"][value="manual"]', checked: true }]);
      assert.strictEqual(dims(state).bounds, false, "Bounds Manual");
      assert.strictEqual(state.dependents["bounds-manual-fields"]?.tabbable, 4, "four fields to type in");
      state = await panel.drive([{ selector: 'input[name="bounds-mode"][value="auto"]', checked: true }]);
      assert.strictEqual(dims(state).bounds, true, "Bounds Auto");
    } finally {
      panel.dispose();
      editor.close();
    }
  });
});
