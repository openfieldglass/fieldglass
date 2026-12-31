// The map's lines show on a light editor background (#2708).
//
// A no-data cell is painted with the editor's background, so lakes and rivers
// on a sea surface temperature field lie on it. Each color the extension
// contributes is a line on the map, and needs 3:1 against that background
// (WCAG 2.2 SC 1.4.11).
//
// This checks the color each line is declared to be, not the color that
// reaches the screen: the layer's opacity (the graticule's 0.35) and the
// antialiasing of a line under 1 px both draw it lighter. Plain mocha.

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";

const ROOT = path.resolve(__dirname, "..", "..", "..");

/** The light editor backgrounds checked: Light Modern's editor, and the gray
 *  of its side bar. */
const BACKGROUNDS = ["#ffffff", "#f3f3f3"];

/** What a default that names a theme color may resolve to in a light theme:
 *  VS Code's registry default and Light Modern's own. A name not listed
 *  fails, so a new one is measured before it ships. */
const REFERENCES: Record<string, string[]> = { foreground: ["#616161", "#3b3b3b"] };

interface Contributed {
  id: string;
  defaults: { light?: string };
}
const colors: Contributed[] = JSON.parse(
  fs.readFileSync(path.join(ROOT, "package.json"), "utf8"),
).contributes.colors;

/** WCAG relative luminance of an opaque `#rrggbb`. */
function luminance(hex: string): number {
  assert.match(hex, /^#[0-9a-f]{6}$/i, "an opaque #rrggbb, which contrast can be measured on");
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(a: string, b: string): number {
  const [low, high] = [luminance(a), luminance(b)].sort((x, y) => x - y);
  return (high + 0.05) / (low + 0.05);
}

suite("The map's line colors on a light editor background (#2708)", () => {
  test("each contributed color's light default is at least 3:1", () => {
    assert.ok(colors.length > 0, "the extension contributes colors");
    const low: string[] = [];
    for (const { id, defaults } of colors) {
      assert.ok(defaults.light, `${id}: no light default`);
      const values = defaults.light.startsWith("#") ? [defaults.light] : REFERENCES[defaults.light];
      assert.ok(values, `${id}: no known light value for ${defaults.light}`);
      for (const value of values) {
        for (const background of BACKGROUNDS) {
          const ratio = contrast(value, background);
          if (ratio < 3) low.push(`${id} ${value} on ${background}: ${ratio.toFixed(2)}`);
        }
      }
    }
    assert.deepStrictEqual(low, []);
  });

  test("the water color inputs start as the light default, before the theme's color seeds them", () => {
    const page = fs.readFileSync(path.join(ROOT, "src", "render-panel.ts"), "utf8");
    for (const [input, id] of [
      ["color-lakes", "fieldglass.mapLakes"],
      ["color-rivers", "fieldglass.mapRivers"],
    ]) {
      const tag = page.match(/<input type="color"[^>]*>/g)?.find((t) => t.includes(`id="${input}"`));
      assert.ok(tag, `the page has #${input}`);
      const value = /value="([^"]*)"/.exec(tag);
      assert.strictEqual(value?.[1], colors.find((c) => c.id === id)?.defaults.light, input);
    }
  });
});
