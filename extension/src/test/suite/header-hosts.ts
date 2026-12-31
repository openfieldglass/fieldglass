// The two hosts of the page with a header (#2672, #2731): a file opened in
// the custom editor, and a render panel of its own, as Open in New Panel
// makes one. Both are the real page through the driver in `real-panel.ts`.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import type { FieldglassEditorProvider } from "../../provider";
import { openEditor, openReal, type PageState, type RealPanel } from "./real-panel";

export interface Opened {
  panel: RealPanel;
  close: () => Promise<void>;
}

/** `bytes` written to a fresh file named `name` and opened in the editor. */
export async function openFile(p: FieldglassEditorProvider, name: string, bytes: Buffer): Promise<Opened> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2103-"));
  const file = path.join(dir, name);
  fs.writeFileSync(file, bytes);
  const panel = await openReal(
    p,
    () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
    "editor",
  );
  return {
    panel,
    close: async () => {
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** A render panel of its own for the file's first message, as Open in New
 *  Panel makes one: it has the header and no Details. */
export async function openPanel(p: FieldglassEditorProvider, name: string, bytes: Buffer): Promise<Opened> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2672-"));
  const file = path.join(dir, name);
  fs.writeFileSync(file, bytes);
  const editor = await openEditor(p, file);
  const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
  return {
    panel,
    close: async () => {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

export const HOSTS = [["the editor", openFile], ["a render panel", openPanel]] as const;

/** The page at `px` wide, the body's padding of 1.5rem a side included, once
 *  it has been laid out. */
export async function atWidth(panel: RealPanel, px: number): Promise<PageState> {
  await panel.drive([{ id: "body", width: `calc(${px}px - 3rem)` }]);
  await panel.pageTimer(60);
  return panel.drive([]);
}

export const WIDTHS = [300, 450, 900];

/** How far under the header's top the map is, which neither the list above the
 *  header nor a scrolled page changes. */
export function below(state: PageState): number {
  assert.ok(state.layout.header, "the header is shown");
  return state.image.top - state.layout.header.top;
}
