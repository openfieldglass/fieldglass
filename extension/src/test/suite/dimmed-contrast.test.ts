// A setting dimmed while its switch is off still reads (#2685): its kept
// value and its label reach 3:1 against the drawer in the four default
// themes, the inactive-text level the design targets. The page resolves the
// theme's colors itself, so this holds no copy of any palette.

import * as assert from "assert";

import { inThemes, openAnimated } from "./themed-panel";

const THEMES = [
  ["Default Dark Modern", "vscode-dark"],
  ["Default Light Modern", "vscode-light"],
  ["Default High Contrast", "vscode-high-contrast"],
  ["Default High Contrast Light", "vscode-high-contrast-light"],
] as const;

suite("Dimmed settings stay readable in every default theme (#2685)", function () {
  this.timeout(120_000);

  test("each dimmed label and kept value reaches 3:1 against the drawer", async () => {
    const seen: string[] = [];
    await inThemes(await openAnimated(), THEMES, (state, theme) => {
      const read = state.dimmedContrast;
      // The slice panel's: graticule, contours, Field B's steppers, the
      // Range and Bounds fields on Auto.
      for (const what of ["graticule spacing label", "graticule spacing value", "contour interval label", "Field B legend", "Field B step box", "range Auto value"]) {
        assert.ok(read.some((r) => r.what === what), `${theme}: ${what} is dimmed on screen: ${JSON.stringify(read)}`);
      }
      for (const r of read) {
        seen.push(`${theme} | ${r.what} | ${r.ratio}`);
        assert.ok(r.ratio >= 3, `${theme}: ${r.what} reads ${r.ratio}:1 (rgb ${r.color} on ${r.background})`);
      }
    });
    console.log(`#2685 dimmed contrast:\n${seen.join("\n")}`);
  });
});
