#!/usr/bin/env node
// Bundle the pages' scripts (#1809): each page's `src/webview/<page>/main.ts`
// and what it imports, into one browser script, `out/webview/<page>.js`, which
// the page loads under its CSP nonce. It also copies the codicon font beside
// them (#1056).
//
//   node scripts/bundle.cjs           bundle once (`npm run bundle`)
//   node scripts/bundle.cjs --watch   bundle again on every change (`npm run watch`)

const fs = require("fs");
const path = require("path");
const esbuild = require("esbuild");

const root = path.resolve(__dirname, "..");

/** VS Code's icon font (#1056), copied beside the pages' scripts, the one
 *  folder a page may load from (`localResourceRoots`). `node_modules` is not
 *  packaged, so this copy is what the .vsix ships. The pages write the rules
 *  that use it themselves (src/codicons.ts). */
function copyCodicons() {
  const from = require.resolve("@vscode/codicons/dist/codicon.ttf");
  const to = path.join(root, "out", "webview", "codicons");
  fs.rmSync(to, { recursive: true, force: true });
  fs.mkdirSync(to, { recursive: true });
  fs.copyFileSync(from, path.join(to, "codicon.ttf"));
}

/** One entry per page: the bundle's name, and its script's source. */
const options = {
  entryPoints: {
    "render-panel": path.join(root, "src", "webview", "render-panel", "main.ts"),
    editor: path.join(root, "src", "webview", "editor", "main.ts"),
    bufr: path.join(root, "src", "webview", "bufr", "main.ts"),
  },
  bundle: true,
  format: "iife",
  platform: "browser",
  target: "es2020",
  outdir: path.join(root, "out", "webview"),
  logLevel: "warning",
};

async function main() {
  copyCodicons();
  if (process.argv.includes("--watch")) {
    const context = await esbuild.context({ ...options, logLevel: "info" });
    await context.watch();
    return;
  }
  await esbuild.build(options);
}

main().catch(() => {
  // esbuild has already printed what failed.
  process.exit(1);
});
