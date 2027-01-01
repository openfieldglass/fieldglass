// The two hosts of the page with a header (#2672, #2731): a file opened in
// the custom editor, and a render panel of its own, as Open in New Panel
// makes one. Both are the real page through the driver in `real-panel.ts`.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import type { FieldglassEditorProvider } from "../../provider";
import { extensionPath, openEditor, openReal, type PageState, type RealPanel } from "./real-panel";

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

/** A committed GRIB2 fixture of `fieldglass-grib2`, by name. */
export function grib2Fixture(name: string): Buffer {
  return fs.readFileSync(path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures", name));
}

/** The polar stereographic fixture on an Earth of radius 80 km with 100 km
 *  cells, which nothing places, so the page lists what it can't use. */
export function unplaceable(): Buffer {
  const bytes = Buffer.from(grib2Fixture("polar_stereographic_surface.grib2"));
  let at = 16; // past §0
  while (at + 5 <= bytes.length && bytes.toString("latin1", at, at + 4) !== "7777") {
    if (bytes[at + 4] === 3) {
      assert.strictEqual(bytes.readUInt16BE(at + 12), 20, "a §3.20 grid");
      bytes[at + 14] = 1; // octet 15: shape of the Earth, radius given
      bytes[at + 15] = 0; // octet 16: scale factor of the radius
      bytes.writeUInt32BE(80_000, at + 16); // octets 17-20: R = 80 km
      bytes.writeUInt32BE(100_000_000, at + 55); // octets 56-59: Dx, 10^-3 m
      bytes.writeUInt32BE(100_000_000, at + 59); // octets 60-63: Dy
      return bytes;
    }
    at += bytes.readUInt32BE(at);
  }
  throw new Error("no §3 in the fixture");
}
