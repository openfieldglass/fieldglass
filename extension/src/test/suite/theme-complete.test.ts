// Both pages are drawn in the theme's own colors, with VS Code's own icons
// (#1056).
//
// Only the buttons had theme colors (#1118). The render panel's selects drew
// with the browser's white or black background in Dark Modern and High
// Contrast, its checkboxes, radio buttons, sliders and color wells were the
// browser's, neither page set `color-scheme`, and the map's line colors were
// the editor's foreground with no way for a theme to set them. Now every
// control takes the colors VS Code's own controls use, with the 2px focus
// ring the buttons have; the pages load the codicon font under their CSP; the
// busy bar stands still and playback pauses when VS Code is set to reduce
// motion; and each map line's color is one the extension contributes
// (`contributes.colors`), which a theme or `workbench.colorCustomizations`
// can set.
//
// Driven through the real pages in a light, a dark and the two high-contrast
// themes. The page resolves the theme's variables itself, with a probe
// element, so the test holds no copy of any theme's colors.

import * as assert from "assert";
import * as vscode from "vscode";

import { type RealPanel } from "./real-panel";
import { inThemes, inThemesRead, openAnimated, openFilePage, pageHasFocus, waitFor, type Opened } from "./themed-panel";
import { type ThemeRead, type ThemeState } from "./theme-probe";

const THEMES = [
  ["Default Light Modern", "vscode-light"],
  ["Default Dark Modern", "vscode-dark"],
  ["Default High Contrast", "vscode-high-contrast"],
  ["Default High Contrast Light", "vscode-high-contrast-light"],
] as const;

const TRANSPARENT = "rgba(0, 0, 0, 0)";
/** The browser's own select and checkbox background, which an unstyled one
 *  draws in a light scheme. */
const BROWSER_WHITE = "rgb(255, 255, 255)";

/** One control of each kind on the slice panel, in the sections it sits in. */
const CONTROLS = {
  select: "#anim-speed",
  checkbox: "#anim-loop",
  radio: 'input[name="range-mode"][value="auto"]',
  range: ".slice-slider",
  color: "#color-coastline",
} as const;

const READS: ThemeRead[] = [
  { name: "select", selector: CONTROLS.select, props: ["backgroundColor", "color", "borderTopColor"] },
  { name: "option", selector: `${CONTROLS.select} option`, props: ["backgroundColor", "color"] },
  { name: "checkbox", selector: CONTROLS.checkbox, props: ["appearance", "backgroundColor", "borderTopColor", "color"] },
  { name: "tick", selector: CONTROLS.checkbox, pseudo: "::before", props: ["content", "fontFamily"] },
  { name: "radio", selector: CONTROLS.radio, props: ["appearance", "backgroundColor", "borderTopColor"] },
  { name: "range", selector: CONTROLS.range, props: ["appearance"] },
  { name: "color", selector: CONTROLS.color, props: ["backgroundColor", "borderTopColor"] },
  { name: "zoomIcon", selector: "#zoom-in .codicon", props: ["fontFamily"] },
  { name: "drawerToggle", selector: "#drawer-toggle", pseudo: "::after", props: ["content", "fontFamily"] },
  { name: "busyBar", selector: ".busy-bar", pseudo: "::after", props: ["animationName"] },
];

/** What each control should take, as the page resolves it. */
const WANT: Record<string, [string, string]> = {
  dropdownBackground: ["backgroundColor", "var(--vscode-dropdown-background)"],
  dropdownListBackground: ["backgroundColor", "var(--vscode-dropdown-listBackground, var(--vscode-dropdown-background))"],
  dropdownForeground: ["color", "var(--vscode-dropdown-foreground)"],
  dropdownBorder: ["borderTopColor", "var(--vscode-dropdown-border, var(--vscode-contrastBorder, transparent))"],
  checkboxBackground: ["backgroundColor", "var(--vscode-checkbox-background, var(--vscode-dropdown-background))"],
  checkboxBorder: [
    "borderTopColor",
    "var(--vscode-checkbox-border, var(--vscode-dropdown-border, var(--vscode-contrastBorder, transparent)))",
  ],
  checkboxForeground: ["color", "var(--vscode-checkbox-foreground, var(--vscode-dropdown-foreground))"],
  inputBackground: ["backgroundColor", "var(--vscode-input-background)"],
  inputBorder: ["borderTopColor", "var(--vscode-input-border, var(--vscode-contrastBorder, var(--vscode-panel-border)))"],
  focusBorder: ["color", "var(--vscode-focusBorder)"],
};

/** The colors the extension contributes for the map's lines, by the color
 *  input each seeds. */
const LINE_COLORS: Array<[id: string, input: string]> = [
  ["fieldglass.mapCoastlines", "color-coastline"],
  ["fieldglass.mapBorders", "color-borders"],
  ["fieldglass.mapLakes", "color-lakes"],
  ["fieldglass.mapRivers", "color-rivers"],
  ["fieldglass.mapGraticule", "color-graticule"],
  ["fieldglass.mapContours", "color-contours"],
  ["fieldglass.mapArrows", "color-vectors"],
];
const cssVar = (id: string) => `--vscode-${id.replace(/\./g, "-")}`;

/** The theme's color as a color input holds it: `#rrggbb`, lower case. */
function hex(css: string): string {
  const s = css.trim().toLowerCase();
  if (/^#[0-9a-f]+$/.test(s) && (s.length === 7 || s.length === 9)) return s.slice(0, 7);
  if (/^#[0-9a-f]{3,4}$/.test(s)) return "#" + s[1] + s[1] + s[2] + s[2] + s[3] + s[3];
  const m = /^rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(s);
  assert.ok(m, `a color, got ${css}`);
  return "#" + [m[1], m[2], m[3]].map((v) => Number(v).toString(16).padStart(2, "0")).join("");
}

/** The slice panel with every drawer section this test reads open. */
async function openAll(): Promise<Opened> {
  const opened = await openAnimated();
  await opened.panel.drive(
    ["data", "color", "overlays", "animate"].map((s) => ({ selector: `.drawer-section[data-section="${s}"]`, open: true })),
  );
  return opened;
}

function read(state: ThemeState, name: string): Record<string, string> {
  const r = state.read[name];
  assert.ok(r, `the page has its ${name}`);
  return r;
}

/** The controls' colors, beside the theme's, in the current theme. */
function assertControls(state: ThemeState, theme: string): void {
  const w = state.want;
  // A probe that resolved nothing would make every check below vacuous.
  assert.notStrictEqual(w.dropdownBackground, TRANSPARENT, `${theme} defines a dropdown background`);
  assert.notStrictEqual(w.checkboxBackground, TRANSPARENT, `${theme} defines a checkbox background`);
  const select = read(state, "select");
  assert.strictEqual(select.backgroundColor, w.dropdownBackground, `${theme}: a select's background is the dropdown's`);
  assert.strictEqual(select.color, w.dropdownForeground, `${theme}: a select's text is the dropdown's`);
  assert.strictEqual(select.borderTopColor, w.dropdownBorder, `${theme}: a select's border is the dropdown's`);
  const option = read(state, "option");
  assert.strictEqual(option.backgroundColor, w.dropdownListBackground, `${theme}: a select's list is the dropdown list's`);
  assert.strictEqual(option.color, w.dropdownForeground, `${theme}: a select's list text is the dropdown's`);
  for (const kind of ["checkbox", "radio"]) {
    const box = read(state, kind);
    assert.strictEqual(box.appearance, "none", `${theme}: the ${kind} is drawn by the page, not the browser`);
    assert.strictEqual(box.backgroundColor, w.checkboxBackground, `${theme}: a ${kind}'s fill is the checkbox's`);
    assert.strictEqual(box.borderTopColor, w.checkboxBorder, `${theme}: a ${kind}'s border is the checkbox's`);
  }
  assert.strictEqual(read(state, "checkbox").color, w.checkboxForeground, `${theme}: the tick is the checkbox's color`);
  const tick = read(state, "tick");
  assert.strictEqual(tick.content, '""', `${theme}: a ticked box shows the codicon check`);
  assert.match(tick.fontFamily, /codicon/, `${theme}: in the codicon font`);
  assert.strictEqual(read(state, "range").appearance, "none", `${theme}: the slider is drawn by the page`);
  const color = read(state, "color");
  assert.strictEqual(color.backgroundColor, w.inputBackground, `${theme}: a color well is framed as an input`);
  assert.strictEqual(color.borderTopColor, w.inputBorder, `${theme}: and bordered as one`);
  // The browser's own parts (a select's open list, the scroll bars) are
  // light or dark with the theme; High Contrast Light is light.
  const light = state.themeKind === "vscode-light" || state.themeKind === "vscode-high-contrast-light";
  assert.strictEqual(state.colorScheme, light ? "light" : "dark", `${theme}: color-scheme`);
}

/** Focus each control in turn, as the Tab key would, and read its ring. */
async function assertRings(panel: RealPanel, theme: string): Promise<void> {
  await pageHasFocus(
    async () => (await panel.theme({})).docHasFocus,
    () => panel.takeFocus(),
    `the render panel in ${theme}`,
  );
  for (const [kind, selector] of Object.entries(CONTROLS)) {
    const state = await panel.theme({
      focus: selector,
      read: [{ name: kind, selector, props: ["outlineStyle", "outlineWidth", "outlineOffset", "outlineColor"] }],
      want: { focusBorder: WANT.focusBorder },
    });
    const ring = read(state, kind);
    const at = `the ${kind} (${selector}) in ${theme}`;
    assert.ok(state.focused !== null, `${at} takes focus`);
    assert.strictEqual(ring.outlineStyle, "solid", `${at}: a ring is drawn`);
    assert.strictEqual(ring.outlineWidth, "2px", `${at}: the ring is 2px, as the buttons' is`);
    assert.strictEqual(ring.outlineOffset, "1px", `${at}: 1px clear of the control`);
    assert.strictEqual(ring.outlineColor, state.want.focusBorder, `${at}: in --vscode-focusBorder`);
  }
}

/** The codicon font is on the page and loaded, under its CSP. */
function assertCodicons(state: ThemeState, what: string): void {
  assert.deepStrictEqual(state.cspViolations, [], `${what}: no CSP violation`);
  assert.ok(state.codicons.sheet, `${what}: no style sheet is loaded from a file, to hold back the page's script`);
  assert.ok(state.codicons.faces > 0, `${what}: the codicon font is declared`);
  assert.strictEqual(state.codicons.loaded, state.codicons.faces, `${what}: and loaded`);
}

/** Set a setting for the test, and put it back after. */
async function withSetting<T>(section: string, key: string, value: unknown, run: () => Promise<T>): Promise<T> {
  const config = vscode.workspace.getConfiguration(section);
  const original = config.inspect(key)?.globalValue;
  await config.update(key, value, vscode.ConfigurationTarget.Global);
  try {
    return await run();
  } finally {
    await vscode.workspace.getConfiguration(section).update(key, original, vscode.ConfigurationTarget.Global);
  }
}

suite("Both pages follow the theme: controls, focus rings, codicons, motion and map colors (#1056)", function () {
  this.timeout(120_000);

  test("every kind of control takes the theme's colors and a 2px focus ring, in light, dark and high contrast", async () => {
    const backgrounds = new Map<string, string>();
    const opened = await openAll();
    await inThemes(opened, THEMES, async (_state, theme, panel) => {
      const state = await panel.theme({ read: READS, want: WANT });
      assertControls(state, theme);
      await assertRings(panel, theme);
      backgrounds.set(state.themeKind, read(state, "select").backgroundColor);
      if (state.bodyClasses.includes("vscode-high-contrast")) await assertInvalidKeepsOutline(panel, theme);
    });
    // Following the theme is not one color in every theme.
    assert.notStrictEqual(backgrounds.get("vscode-light"), backgroundsOrFail(backgrounds, "vscode-dark"));
    // In Dark Modern and High Contrast a select is not the browser's white
    // (seen in the 0.6.0 manual pass).
    for (const kind of ["vscode-dark", "vscode-high-contrast"]) {
      assert.notStrictEqual(backgrounds.get(kind), BROWSER_WHITE, `${kind}: a select is not drawn white`);
    }
  });

  test("the codicon font loads under each page's CSP, with no violation, and the icons draw in it", async () => {
    const opened = await openAll();
    try {
      const state = await opened.panel.theme({ read: READS });
      assertCodicons(state, "the render panel");
      assert.match(read(state, "zoomIcon").fontFamily, /codicon/, "the zoom buttons are codicons");
      const toggle = read(state, "drawerToggle");
      assert.strictEqual(toggle.content, '""', "the drawer's button shows a codicon chevron");
      assert.match(toggle.fontFamily, /codicon/);
    } finally {
      opened.close();
    }
    const page = await openFilePage();
    try {
      const state = await waitForRead(() => page.theme({}), (s) => s.codicons.faces > 0);
      assertCodicons(state, "the file page");
    } finally {
      await page.close();
    }
  });

  test("neither page's CSS writes a color by hand: every color is the theme's", async () => {
    const opened = await openAll();
    try {
      assert.deepStrictEqual((await opened.panel.theme({})).styleColors, [], "the render panel");
    } finally {
      opened.close();
    }
    const page = await openFilePage();
    try {
      const state = await page.theme({});
      assert.deepStrictEqual(state.styleColors, [], "the file page");
      // And the file page's color-scheme follows the theme too.
      await inThemesRead(
        () => page.theme({}),
        () => undefined,
        THEMES,
        (s, theme) => {
          const light = s.themeKind === "vscode-light" || s.themeKind === "vscode-high-contrast-light";
          assert.strictEqual(s.colorScheme, light ? "light" : "dark", `the file page's color-scheme in ${theme}`);
          assertCodicons(s, `the file page in ${theme}`);
        },
      );
    } finally {
      await page.close();
    }
  });

  test("with VS Code set to reduce motion, the busy bar stands still and playback pauses; Play still plays", async () => {
    const { panel, close } = await openAll();
    try {
      const busy = [{ name: "busyBar", selector: ".busy-bar", pseudo: "::after", props: ["animationName"] }];
      const before = await panel.theme({ read: busy });
      assert.ok(!before.bodyClasses.includes("vscode-reduce-motion"), "the test host starts with motion");
      assert.strictEqual(read(before, "busyBar").animationName, "busy-run", "the busy bar runs");
      await panel.drive([{ id: "anim-play", click: true }]);
      await waitFor(panel, (s) => s.transport!.some((b) => b.id === "anim-play" && b.ariaLabel === "Pause"), "playback");
      await withSetting("workbench", "reduceMotion", "on", async () => {
        const after = await waitForRead(() => panel.theme({ read: busy }), (s) => s.bodyClasses.includes("vscode-reduce-motion"));
        assert.strictEqual(read(after, "busyBar").animationName, "none", "the busy bar stands still");
        await waitFor(panel, (s) => s.transport!.some((b) => b.id === "anim-play" && b.ariaLabel === "Play"), "playback paused");
        // Pressed now, Play plays: the user asked for it.
        await panel.drive([{ id: "anim-play", click: true }]);
        await waitFor(panel, (s) => s.transport!.some((b) => b.id === "anim-play" && b.ariaLabel === "Pause"), "playback again");
        await panel.drive([{ id: "anim-play", click: true }]);
      });
    } finally {
      close();
    }
  });

  test("the map's line colors are contributed theme colors, which seed the color inputs and draw the lines", async () => {
    const ext = vscode.extensions.getExtension("fieldglass.fieldglass");
    assert.ok(ext, "extension is installed");
    const contributed: Array<{ id: string; defaults: Record<string, string> }> = ext.packageJSON.contributes.colors;
    assert.deepStrictEqual(
      contributed.map((c) => c.id).sort(),
      LINE_COLORS.map(([id]) => id).sort(),
      "one contributed color per map line",
    );
    for (const c of contributed) {
      assert.deepStrictEqual(
        Object.keys(c.defaults).sort(),
        ["dark", "highContrast", "highContrastLight", "light"],
        `${c.id} has a default for every kind of theme`,
      );
    }
    const vars = LINE_COLORS.map(([id]) => cssVar(id));
    const inputs = LINE_COLORS.map(([, input]) => input);
    // Each color input starts as its line's theme color, in every theme. A
    // slice panel has no arrows, so no arrow color; the GRIB panels that do
    // seed it by the same code.
    await inThemes(await openAll(), THEMES, async (_state, theme, panel) => {
      const state = await panel.theme({ vars, values: inputs });
      for (const [id, input] of LINE_COLORS) {
        const value = state.vars[cssVar(id)];
        assert.ok(value, `${theme} gives ${id} a value`);
        if (input === "color-vectors") {
          assert.strictEqual(state.values[input], null, "a slice panel has no arrows");
          continue;
        }
        assert.strictEqual(state.values[input], hex(value), `${theme}: #${input} starts as ${id}`);
      }
    });
    // A color set in workbench.colorCustomizations reaches the page, its
    // input and the line drawn: the graticule in magenta.
    const { panel, close } = await openAll();
    try {
      await withSetting("workbench", "colorCustomizations", { "fieldglass.mapGraticule": "#ff00ff" }, async () => {
        const state = await waitForRead(
          () => panel.theme({ vars, values: inputs }),
          (s) => s.values["color-graticule"] === "#ff00ff",
        );
        assert.strictEqual(state.vars[cssVar("fieldglass.mapGraticule")].toLowerCase(), "#ff00ff");
        await panel.drive([{ id: "overlay-graticule", checked: true }]);
        const drawn = await waitForRead(() => panel.theme({ pixel: "#overlay" }), (s) => s.pixel !== null);
        assert.deepStrictEqual(drawn.pixel!.slice(0, 3), [255, 0, 255], "the graticule is drawn in it");
      });
    } finally {
      close();
    }
  });
});

function backgroundsOrFail(m: Map<string, string>, k: string): string {
  const v = m.get(k);
  assert.ok(v, `a background read in ${k}`);
  return v;
}

/** In a high-contrast theme, the dashed hover outline is on a number field
 *  under the pointer, but not on one marked invalid: there the error outline
 *  stays, which the hover rule would outrank. */
async function assertInvalidKeepsOutline(panel: RealPanel, theme: string): Promise<void> {
  const MANUAL = { selector: 'input[name="range-mode"][value="manual"]', checked: true };
  const AUTO = { selector: 'input[name="range-mode"][value="auto"]', checked: true };
  await panel.drive([{ id: "range-min", value: 240 }, { id: "range-max", value: 260 }, MANUAL]);
  const drawn = await waitFor(panel, (s) => s.rangeInvalid.length === 0, "a range drawn");
  // Not focused, as a focused field keeps its ring instead.
  await panel.drive([{ id: "range-min", blur: true }]);
  const valid = await panel.theme({ hoverOutlines: "#range-min" });
  assert.ok(
    valid.hoverOutlines && valid.hoverOutlines.length > 0,
    `${theme}: a valid field gets the hover outline: ${JSON.stringify({ found: valid.hoverOutlines, focused: valid.focused, invalid: drawn.rangeInvalid })}`,
  );
  await panel.drive([{ id: "range-min", value: 300 }, { id: "range-max", value: 290 }, { id: "range-min", blur: true }]);
  await waitFor(panel, (s) => s.rangeInvalid.length === 2, "the range refused");
  const invalid = await panel.theme({ hoverOutlines: "#range-min" });
  assert.deepStrictEqual(invalid.hoverOutlines, [], `${theme}: no hover rule outlines a field marked invalid`);
  await panel.drive([AUTO]);
  await waitFor(panel, (s) => s.rangeInvalid.length === 0, "the range back on Auto");
}

/** Read through `read` until `ok` holds. */
async function waitForRead<T>(read: () => Promise<T>, ok: (s: T) => boolean): Promise<T> {
  const until = Date.now() + 15_000;
  for (;;) {
    const s = await read();
    if (ok(s)) return s;
    if (Date.now() > until) throw new Error(`timed out; last read ${JSON.stringify(s).slice(0, 400)}`);
    await new Promise((r) => setTimeout(r, 100));
  }
}
