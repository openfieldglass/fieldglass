// Shared HTML utilities for the extension's webview panels. Both the
// main metadata view (`provider.ts::renderHtml`) and the render-panel
// pop-out (`render-panel.ts::renderImagePanelHtml`) need the same
// escaping + CSP-nonce helpers, and load their bundled page scripts the same
// way (`pageScriptTags`, #1809); keep them here so neither has to
// re-implement them.

import { randomBytes } from "crypto";
import * as path from "path";
import * as vscode from "vscode";

import { codiconContent, codiconCss } from "./codicons";
import { PAGE_DATA_ID } from "./webview/page-data";

export function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/** CSPRNG-derived nonce string suitable for the CSP `script-src
 *  'nonce-…'` directive — the boundary that lets only the page's own
 *  script, its bundle (#1809), run inside a `default-src 'none'` policy. Hex-encoded so all 128 bits of
 *  entropy survive (stripping non-alphanumerics from base64 would discard
 *  the `+`/`/`/`=` characters and weaken the nonce). */
export function nonce(): string {
  return randomBytes(16).toString("hex");
}

/** The keyboard focus ring of every button and disclosure toggle on the
 *  extension's pages, the file page and the render panel alike (#1717): a
 *  2px line in the theme's focus color, 1px clear of the control so it does
 *  not merge with the button's own border. VS Code's workbench draws 1px, and
 *  in a long table of identical Render buttons that is easy to lose; 2px is
 *  the minimum WCAG 2.4.13 asks for. The ring reaches 3px past the control,
 *  which the file page's scroll padding allows for. */
export const FOCUS_RING_CSS = "outline: 2px solid var(--vscode-focusBorder); outline-offset: 1px;";

/** The controls both pages share, in the theme's own colors (#1056): the
 *  browser's parts of a page in the theme's light or dark, every select,
 *  checkbox, radio button, slider and color well in the `--vscode-*` colors
 *  VS Code's own controls use, the keyboard focus ring on each, and in a
 *  high-contrast theme the dashed hover outline VS Code draws there.
 *
 *  High Contrast Light carries `vscode-high-contrast` as well as its own
 *  class, so a rule for it is matched first, and the dark high-contrast rule
 *  excludes it. */
export const THEME_CONTROLS_CSS = `
    /* A select's open list, the scroll bars and a color picker are drawn by
       the browser, light or dark by color-scheme, which VS Code leaves unset
       (#1056). On the root, so the page's own scroll bars follow too. */
    html:has(> body.vscode-high-contrast-light), html:has(> body.vscode-light) { color-scheme: light; }
    html:has(> body.vscode-high-contrast:not(.vscode-high-contrast-light)), html:has(> body.vscode-dark) { color-scheme: dark; }
    select {
      background-color: var(--vscode-dropdown-background);
      color: var(--vscode-dropdown-foreground);
      border: 1px solid var(--vscode-dropdown-border, var(--vscode-contrastBorder, transparent));
      border-radius: 2px;
      font-family: inherit;
      font-size: inherit;
    }
    option, optgroup {
      background-color: var(--vscode-dropdown-listBackground, var(--vscode-dropdown-background));
      color: var(--vscode-dropdown-foreground);
    }
    /* Drawn here rather than by the browser, which has no theme colors to
       draw with: the box in the checkbox colors, and a checked box's tick
       the codicon VS Code's own checkboxes show. */
    input[type="checkbox"], input[type="radio"] {
      appearance: none;
      box-sizing: border-box;
      width: 14px;
      height: 14px;
      margin: 0;
      flex: none;
      display: inline-grid;
      place-content: center;
      vertical-align: middle;
      background-color: var(--vscode-checkbox-background, var(--vscode-dropdown-background));
      border: 1px solid var(--vscode-checkbox-border, var(--vscode-dropdown-border, var(--vscode-contrastBorder, transparent)));
      border-radius: 3px;
      color: var(--vscode-checkbox-foreground, var(--vscode-dropdown-foreground));
      cursor: pointer;
    }
    input[type="radio"] { border-radius: 50%; }
    input[type="checkbox"]:checked::before { content: ${codiconContent("check")}; font: normal normal normal 12px/1 codicon; }
    input[type="radio"]:checked::before { content: ""; width: 6px; height: 6px; border-radius: 50%; background-color: currentColor; }
    /* A slider: a track in the input colors and a thumb in the button's. */
    input[type="range"] { appearance: none; background: transparent; height: 1rem; cursor: pointer; }
    input[type="range"]::-webkit-slider-runnable-track {
      box-sizing: border-box;
      height: 4px;
      border-radius: 2px;
      background-color: var(--vscode-input-background);
      border: 1px solid var(--vscode-input-border, var(--vscode-contrastBorder, var(--vscode-panel-border)));
    }
    input[type="range"]::-webkit-slider-thumb {
      appearance: none;
      box-sizing: border-box;
      width: 12px;
      height: 12px;
      margin-top: -5px;
      border-radius: 50%;
      background-color: var(--vscode-button-background);
      border: 1px solid var(--vscode-contrastBorder, var(--vscode-button-background));
    }
    /* A color well: the color it holds, framed as an input is. */
    input[type="color"] {
      box-sizing: border-box;
      padding: 1px;
      background-color: var(--vscode-input-background);
      border: 1px solid var(--vscode-input-border, var(--vscode-contrastBorder, var(--vscode-panel-border)));
      border-radius: 2px;
      cursor: pointer;
    }
    input[type="color"]::-webkit-color-swatch-wrapper { padding: 0; }
    input[type="color"]::-webkit-color-swatch { border: none; border-radius: 1px; }
    select:disabled, input[type="checkbox"]:disabled, input[type="radio"]:disabled,
    input[type="range"]:disabled, input[type="color"]:disabled { opacity: 0.4; cursor: default; }
    select:focus-visible, input[type="checkbox"]:focus-visible, input[type="radio"]:focus-visible,
    input[type="range"]:focus-visible, input[type="color"]:focus-visible, summary:focus-visible {
      ${FOCUS_RING_CSS}
    }
    /* High contrast themes have no hover fills: VS Code outlines what is under
       the pointer with a dashed line in the contrast color, and so does this.
       A focused control keeps its ring, and a field marked invalid keeps
       its error outline (render-panel.ts), which this rule would otherwise
       outrank. */
    body.vscode-high-contrast button:hover:not(:disabled):not(:focus-visible),
    body.vscode-high-contrast select:hover:not(:disabled):not(:focus-visible),
    body.vscode-high-contrast input:hover:not(:disabled):not(:focus-visible):not([aria-invalid="true"]) {
      outline: 1px dashed var(--vscode-contrastActiveBorder);
      outline-offset: -1px;
    }
`;

/** The codicon font (#1056), which `npm run bundle` copies from
 *  `@vscode/codicons` beside the pages' scripts. */
const CODICON_FONT = path.join(__dirname, "webview", "codicons", "codicon.ttf");

/** The rules that draw the codicons on a page, for its `<style>`
 *  (codicons.ts). The page's CSP must allow the webview's own origin as a
 *  `font-src`. */
export function codiconStyles(webview: vscode.Webview): string {
  return codiconCss(webview.asWebviewUri(vscode.Uri.file(CODICON_FONT)).toString());
}

/** The folder the pages' scripts are bundled into (`npm run compile`, from
 *  `src/webview/`). It is the only folder a page may load from: the webviews'
 *  `localResourceRoots` (#1809). */
export const PAGE_SCRIPT_ROOT = path.join(__dirname, "webview");

/** The pages' bundled scripts (`npm run bundle`): the render panel's, the
 *  file page's and a BUFR file's page's (#1998). */
const RENDER_PANEL_SCRIPT = path.join(PAGE_SCRIPT_ROOT, "render-panel.js");
const EDITOR_SCRIPT = path.join(PAGE_SCRIPT_ROOT, "editor.js");
const BUFR_SCRIPT = path.join(PAGE_SCRIPT_ROOT, "bufr.js");

/** The tags that run page script `name` (`out/webview/<name>.js`) with
 *  `data`: the data in a JSON block, read by `readPageData` in
 *  `webview/page-data.ts`, then the script, which loads under the page's CSP
 *  nonce. A file's names and units reach `data`, so `<` is written as its
 *  `\u003c` escape: a `</script>` in one cannot close the block, and the JSON
 *  parses back to the same text. */
export function pageScriptTags(
  webview: vscode.Webview,
  cspNonce: string,
  name: "render-panel" | "editor" | "bufr",
  data: unknown,
): string {
  const file = name === "editor" ? EDITOR_SCRIPT : name === "bufr" ? BUFR_SCRIPT : RENDER_PANEL_SCRIPT;
  const src = webview.asWebviewUri(vscode.Uri.file(file));
  const json = JSON.stringify(data).replace(/</g, "\\u003c");
  return `<script type="application/json" id="${PAGE_DATA_ID}">${json}</script>
  <script nonce="${cspNonce}" src="${escapeHtml(src.toString())}"></script>`;
}
