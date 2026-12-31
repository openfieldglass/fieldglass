// A setting dimmed while its switch is off still reads (#2685): its kept
// value and its label reach 3:1 against the drawer in the four default
// themes, the inactive-text level the design targets. The page resolves the
// theme's colors itself, so this holds no copy of any palette.

import * as assert from "assert";

import { inThemes, openAnimated, type Opened, openWindMap } from "./themed-panel";

const THEMES = [
  ["Default Dark Modern", "vscode-dark"],
  ["Default Light Modern", "vscode-light"],
  ["Default High Contrast", "vscode-high-contrast"],
  ["Default High Contrast Light", "vscode-high-contrast-light"],
] as const;

suite("Dimmed settings stay readable in every default theme (#2685)", function () {
  this.timeout(120_000);

  // Each panel's dimmed readings, all required on screen: the slice
  // panel's graticule, contours, Field B steppers and Range on Auto; the
  // GRIB panel's arrow components, Field B picker, Bounds on Auto and the
  // arrow key's placeholder.
  const PANELS: Array<[string, () => Promise<Opened>, string[]]> = [
    ["slice panel", openAnimated, ["graticule spacing label", "graticule spacing value", "contour interval label", "Field B legend", "Field B step box", "range Auto value"]],
    ["GRIB panel", openWindMap, ["arrow component", "Field B legend", "Field B picker", "bounds Auto value", "arrow key placeholder"]],
  ];
  for (const [name, open, want] of PANELS) {
    test(`${name}: each dimmed label and kept value reaches 3:1 against the drawer`, async () => {
      const seen: string[] = [];
      await inThemes(await open(), THEMES, (state, theme) => {
        const read = state.dimmedContrast;
        for (const what of want) {
          assert.ok(read.some((r) => r.what === what), `${theme}: ${what} is dimmed on screen: ${JSON.stringify(read)}`);
        }
        for (const r of read) {
          seen.push(`${theme} | ${r.what} | ${r.ratio}`);
          assert.ok(r.ratio >= 3, `${theme}: ${r.what} reads ${r.ratio}:1 (rgb ${r.color} on ${r.background})`);
        }
      });
      console.log(`#2685 dimmed contrast (${name}):\n${seen.join("\n")}`);
    });
  }
});
