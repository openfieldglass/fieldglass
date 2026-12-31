// A HEALPix grid whose `Lo` is not 45° is drawn turned, and the editor says so
// beside the map; one Fieldglass refuses to place says why in its row, where
// it said "the grid declares no points" (#2103).
//
// Every test opens the real editor through VS Code (`vscode.openWith`) and
// drives its real page through the driver in `real-panel.ts`, over the
// committed GRIB2 fixtures: `healpix_n4_ring_lo0.grib2` and
// `healpix_n2_nested_lo100p5.grib2` are the standard fixtures with `Lo`
// patched (`tools/build_grib2_healpix_rotated_fixtures.py`), and the refused
// grids are `healpix_n4_ring.grib2` patched here, as the Rust tests patch it.

import * as assert from "assert";
import { execFileSync } from "child_process";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { loadNative } from "../../native";
import type { FieldglassEditorProvider } from "../../provider";
import { renderImagePanelHtml } from "../../render-panel";
import { fakeWebview } from "./fake-webview";
import { extensionPath, isType, type Msg, openEditor, openReal, type PageState, provider, type RealPanel } from "./real-panel";

const FIXTURES = path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures");
const drawnOrRefused = (m: Msg) => m && (m.type === "gridReady" || m.type === "gridError");

function fixture(name: string): Buffer {
  return fs.readFileSync(path.join(FIXTURES, name));
}

/** The standard Nside 4 ring fixture with `patch` written into its section 3
 *  at octet `at`, counted from one at the section's start. */
function edited(at: number, patch: number[]): Buffer {
  const bytes = fixture("healpix_n4_ring.grib2");
  const s3 = 16 + bytes.readUInt32BE(16);
  assert.strictEqual(bytes[s3 + 4], 3, "section 3 starts here");
  patch.forEach((b, i) => (bytes[s3 + at - 1 + i] = b));
  return bytes;
}

interface Opened {
  panel: RealPanel;
  close: () => Promise<void>;
}

async function openFile(p: FieldglassEditorProvider, name: string, bytes: Buffer): Promise<Opened> {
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
async function openPanel(p: FieldglassEditorProvider, name: string, bytes: Buffer): Promise<Opened> {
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

/** With FIELDGLASS_SHOTS_DIR set, the window as it is, for a reviewer. Only
 *  on a virtual display: never the desktop's. */
async function shot(name: string): Promise<void> {
  const dir = process.env.FIELDGLASS_SHOTS_DIR;
  if (!dir || !process.env.DISPLAY || process.env.DISPLAY.startsWith(":0")) return;
  fs.mkdirSync(dir, { recursive: true });
  // The webview paints a moment after the page reports what it shows.
  await new Promise((r) => setTimeout(r, 1500));
  execFileSync("import", ["-window", "root", path.join(dir, `${name}.png`)]);
}

/** The page at `px` wide, the body's padding of 1.5rem a side included, once
 *  it has been laid out. */
async function atWidth(panel: RealPanel, px: number): Promise<PageState> {
  await panel.drive([{ id: "body", width: `calc(${px}px - 3rem)` }]);
  await panel.pageTimer(60);
  return panel.drive([]);
}

const WIDTHS = [300, 450, 900];

/** How far under the header's top the map is, which neither the list above the
 *  header nor a scrolled page changes. */
function below(state: PageState): number {
  assert.ok(state.layout.header, "the header is shown");
  return state.image.top - state.layout.header.top;
}

async function pickMessage(panel: RealPanel, index: number): Promise<Msg> {
  const from = panel.sent.length;
  await panel.drive([{ selector: `#inventory button.inv-draw[data-message-index="${index}"]`, click: true }]);
  return panel.waitSent(drawnOrRefused, from, `message ${index} drawn`);
}

suite("A HEALPix grid drawn turned says so (#2103)", function () {
  this.timeout(120_000);

  teardown(async () => {
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  });

  // A panel opened on its own ("Open in New Panel") is written once for its
  // message and never sent a pick, so the note must be in the page as written.
  test("a panel is written with the note for a turned grid, and without one otherwise", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const note = (name: string) => {
      const meta = native.open(fixture(name)).message(0);
      const html = renderImagePanelHtml(fakeWebview(), meta, "summary", [], []);
      const tag = /<details class="grid-note" id="grid-turned-note"( hidden)?>.*?<p id="grid-turned-full" role="note">([^<]*)<\/p>/.exec(html);
      assert.ok(tag, `${name}: the page has the note's place`);
      return tag[1] ? null : tag[2];
    };
    assert.match(note("healpix_n4_ring_lo0.grib2") ?? "", /^This HEALPix grid states 0° .*eccodes GRIB2 sample/);
    assert.match(note("healpix_n2_nested_lo100p5.grib2") ?? "", /turned 55\.5° east\.$/);
    assert.strictEqual(note("healpix_n4_ring.grib2"), null);
  });

  test("a file of one turned grid opens drawn, with the note beside the map", async () => {
    const opened = await openFile(await provider(), "lo0.grib2", fixture("healpix_n4_ring_lo0.grib2"));
    try {
      const drawn = await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.ok(isType("gridReady")(drawn), `${drawn.error ?? ""}`);
      const state = await opened.panel.drive([]);
      assert.ok(state.turnedNote, "the note is shown");
      assert.match(state.turnedNote, /^This HEALPix grid states 0° /);
      assert.match(state.turnedNote, /drawn turned 45° west/);
      assert.match(state.turnedNote, /eccodes GRIB2 sample often state 0° by mistake/);
      const [row] = state.inventory?.rows ?? [];
      assert.match(row.meta, /grid turned/);
      assert.strictEqual(row.reason, null, "a turned grid is drawn");
    } finally {
      await opened.close();
    }
  });

  // The longer of the two notes, in both hosts. Its line is cut short like
  // the header's others, and opens to the whole note over the map, since a
  // render panel has nowhere else to read it (#2672).
  for (const [host, open] of [["the editor", openFile], ["a render panel", openPanel]] as const) {
    test(`the line opens to the whole note in ${host}, narrow or wide`, async () => {
      const opened = await open(await provider(), "lo0.grib2", fixture("healpix_n4_ring_lo0.grib2"));
      const { panel } = opened;
      const slug = host.replace(/^(the|a) /, "").replace(" ", "-");
      try {
        await panel.waitSent(isType("gridReady"), 0, "the first render");
        for (const px of WIDTHS) {
          const what = `${host}, ${px} px`;
          const shut = await atWidth(panel, px);
          await shot(`${slug}-${px}`);
          const note = shut.turnedNote ?? "";
          assert.match(note, /eccodes GRIB2 sample often state 0° by mistake.*is drawn\.$/);
          const line = shut.turnedDisclosure;
          assert.ok(line && !line.open && !line.full, `${what}: the note starts closed`);
          assert.strictEqual(line.expanded, "false", what);
          assert.strictEqual(line.title, note, `${what}: the tooltip is the whole note`);

          await panel.drive([{ id: "grid-turned-line", click: true }]);
          await panel.pageTimer(60);
          const opening = await panel.drive([]);
          assert.strictEqual(below(opening), below(shut), `${what}: opening the note moved the map`);
          await shot(`${slug}-${px}-open`);
          const state = await panel.drive([{ id: "grid-turned-full", scroll: true }]);
          const full = state.turnedDisclosure?.full;
          assert.ok(state.turnedDisclosure?.open && full, `${what}: a click opens the note`);
          assert.strictEqual(state.turnedDisclosure.expanded, "true", what);
          assert.strictEqual(full.text, note, what);
          assert.ok(!full.overflows, `${what}: the opened note overflows its box`);
          assert.strictEqual(full.covered, false, `${what}: the opened note's last line is not on screen`);
          const header = state.layout.header;
          assert.ok(header && full.box.left >= header.left - 0.5 && full.box.right <= header.right + 0.5,
            `${what}: the opened note is wider than the header`);

          const again = await panel.drive([{ id: "grid-turned-line", click: true }]);
          await panel.pageTimer(60);
          assert.ok(again.turnedDisclosure && !again.turnedDisclosure.full, `${what}: a second click closes it`);
          assert.strictEqual((await panel.drive([])).turnedDisclosure?.expanded, "false", what);
        }
      } finally {
        await opened.close();
      }
    });

    // Enter and Space open a `summary` themselves, which a script's key press
    // does not reproduce: what the page owes is a `summary` in the Tab order
    // that leaves both keys alone.
    test(`the note's line takes the keyboard in ${host}`, async () => {
      const opened = await open(await provider(), "lo0.grib2", fixture("healpix_n4_ring_lo0.grib2"));
      const { panel } = opened;
      try {
        await panel.waitSent(isType("gridReady"), 0, "the first render");
        const state = await panel.drive([{ id: "grid-turned-line", focus: true }]);
        const line = state.turnedDisclosure;
        assert.ok(line, "the note is shown");
        assert.strictEqual(line.tag, "summary");
        assert.strictEqual(line.tabIndex, 0);
        assert.ok(line.focused, "the line takes focus");
        for (const key of ["Enter", " "]) {
          const pressed = await panel.drive([{ id: "grid-turned-line", key }]);
          assert.strictEqual(pressed.toolbar.keyPrevented, false, `the page cancels ${JSON.stringify(key)}`);
        }
      } finally {
        await opened.close();
      }
    });
  }

  test("the map stays put as the editor moves between a turned grid and a standard one", async () => {
    const bytes = Buffer.concat([
      fixture("healpix_n4_ring.grib2"),
      fixture("healpix_n4_ring_lo0.grib2"),
      fixture("healpix_n2_nested_lo100p5.grib2"),
    ]);
    const opened = await openFile(await provider(), "three.grib2", bytes);
    const { panel } = opened;
    try {
      // The file opens drawn on message 0, so each round starts at 1.
      for (const px of WIDTHS) {
        const tops: number[] = [];
        for (const index of [1, 2, 0]) {
          const drawn = await pickMessage(panel, index);
          assert.ok(isType("gridReady")(drawn), `${drawn.error ?? ""}`);
          const state = await atWidth(panel, px);
          assert.strictEqual(!!state.turnedNote, index !== 0, `message ${index}: the note`);
          // The header has room for the note's line because a turned grid
          // has no "Not available" line under it.
          assert.strictEqual(state.unavailable?.display, "none", `message ${index}`);
          tops.push(below(state));
        }
        assert.ok(tops.every((t) => Math.abs(t - tops[0]) < 0.5), `${px} px: the map moved: ${tops}`);
      }
    } finally {
      await opened.close();
    }
  });

  test("the note follows the message the editor moves to", async () => {
    const bytes = Buffer.concat([
      fixture("healpix_n4_ring.grib2"),
      fixture("healpix_n4_ring_lo0.grib2"),
      fixture("healpix_n2_nested_lo100p5.grib2"),
    ]);
    const opened = await openFile(await provider(), "three.grib2", bytes);
    const { panel } = opened;
    try {
      // A file of many fields opens on its list, with nothing drawn and no note.
      assert.strictEqual((await panel.drive([])).turnedNote, null);
      const notes: Array<string | null> = [];
      for (const index of [1, 2, 0, 1]) {
        const drawn = await pickMessage(panel, index);
        assert.ok(isType("gridReady")(drawn), `${drawn.error ?? ""}`);
        notes.push((await panel.drive([])).turnedNote);
      }
      assert.match(notes[0] ?? "", /turned 45° west\. Files written from the eccodes GRIB2 sample/);
      assert.match(notes[1] ?? "", /states 100\.5° .* turned 55\.5° east\.$/);
      assert.ok(!(notes[1] ?? "").includes("eccodes"), "only 0 can be the sample's");
      assert.strictEqual(notes[2], null, "the standard grid says nothing");
      assert.match(notes[3] ?? "", /turned 45° west/, "and the note comes back");
      // The tooltip and the opened note follow with the line.
      const open = (await panel.drive([{ id: "grid-turned-line", click: true }])).turnedDisclosure;
      assert.strictEqual(open?.title, notes[3]);
      assert.strictEqual(open?.full?.text, notes[3]);
    } finally {
      await opened.close();
    }
  });

  test("a grid Fieldglass refuses to place says why in its row, not that it has no points", async () => {
    // (octet of §3, bytes, what the reason must name)
    const refused: Array<[number, number[], RegExp]> = [
      [36, [0xff, 0xff, 0xff, 0xff], /codes Lo, the longitude of the first rhomboid, as missing/],
      [40, [0], /grid point position 0 \(code table 3\.8\); only 4/],
      [40, [255], /grid point position 255, which code table 3\.8 reserves or codes missing/],
      [42, [0x80], /scanning mode 0b10000000 \(flag table 3\.13\)/],
      [42, [0x01], /scanning mode 0b00000001, which sets bits flag table 3\.13 reserves/],
    ];
    // The standard grid last, so the file opens drawn on the one it can draw.
    const bytes = Buffer.concat([...refused.map(([at, patch]) => edited(at, patch)), fixture("healpix_n4_ring.grib2")]);
    const opened = await openFile(await provider(), "refused.grib2", bytes);
    try {
      await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      const rows = (await opened.panel.drive([])).inventory?.rows ?? [];
      assert.strictEqual(rows.length, 6);
      refused.forEach(([, , names], i) => {
        const row = rows[i];
        assert.strictEqual(row.button, null, `message ${i} offers no render`);
        assert.ok(row.reason, `message ${i} says why`);
        // The row says why plainly, and its Details keep the reader's words
        // for a bug report (#2389).
        assert.match(
          row.reason,
          /^(The grid description is damaged, so Fieldglass can't tell where its points go|Its grid is laid out in a way Fieldglass doesn't draw)\.$/,
          `message ${i}`,
        );
        assert.strictEqual(row.notDrawn?.text, "Not drawn", `message ${i} is marked`);
        const said = row.details.find(([k]) => k === "Reason")?.[1] ?? "";
        assert.match(said, names, `message ${i}`);
        assert.ok(!row.reason.includes("declares no points"), row.reason);
      });
      assert.strictEqual(rows[5].reason, null, "the standard grid is drawn");
    } finally {
      await opened.close();
    }
  });

  // The committed fixture of #2119: `Lo` coded missing and a reserved grid
  // point position are `refused`, position 0 is `unsupported`. Rust says why
  // in `placementRefusal`, and the row shows it in place of a Render button.
  // The reason is Rust's words, never one read off `unplaceable`, which
  // still draws in its own grid coordinates.
  test("a refused HEALPix message shows the reason in place of a render, and offers no source view (#2119)", async () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = Buffer.concat([fixture("healpix_n4_ring_refused.grib2"), fixture("healpix_n4_ring.grib2")]);
    const handle = native.open(bytes);
    const want: Array<[string, RegExp]> = [
      ["refused", /codes Lo, the longitude of the first rhomboid, as missing/],
      ["refused", /grid point position 6, which code table 3\.8 reserves/],
      ["unsupported", /grid point position 0 \(code table 3\.8\)/],
    ];
    const reasons = want.map(([placement, names], i) => {
      const m = handle.messageListing(i);
      assert.strictEqual(m.placement, placement, `message ${i}`);
      assert.strictEqual(m.supports.sourceView, false, `message ${i} has no source view`);
      assert.strictEqual(m.reprojectable, false, `message ${i}`);
      assert.ok(m.placementRefusal, `message ${i} says why`);
      assert.match(m.placementRefusal, names, `message ${i}`);
      return m.placementRefusal;
    });
    assert.strictEqual(handle.messageListing(3).placement, "placed");
    assert.strictEqual(handle.messageListing(3).placementRefusal, null);

    const opened = await openFile(await provider(), "refused-2119.grib2", bytes);
    try {
      // The one message it can draw is drawn, and nothing else is asked for.
      const drawn = await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.ok(isType("gridReady")(drawn), `${drawn.error ?? ""}`);
      const state = await opened.panel.drive([]);
      const rows = state.inventory?.rows ?? [];
      assert.strictEqual(rows.length, 4);
      reasons.forEach((why, i) => {
        assert.strictEqual(rows[i].button, null, `message ${i} offers no render`);
        // Damaged (`refused`) and laid out another way (`unsupported`) read
        // apart, and Rust's words are the row's Details (#2389).
        assert.strictEqual(
          rows[i].reason,
          i < 2
            ? "The grid description is damaged, so Fieldglass can't tell where its points go."
            : "Its grid is laid out in a way Fieldglass doesn't draw.",
          `message ${i}`,
        );
        const said = rows[i].details.find(([k]) => k === "Reason")?.[1] ?? "";
        assert.ok(said.includes(why), `message ${i}: ${said}`);
        assert.ok(!rows[i].reason?.includes("declares no points"), `message ${i}`);
        assert.ok(!rows[i].current, `message ${i} is not the one drawn`);
      });
      assert.strictEqual(rows[3].reason, null, "the standard grid is drawn");
      assert.ok(rows[3].current, "and it is the one shown");
      // Nothing but the standard grid was drawn: no source view of a refused one.
      const drawnIndexes = opened.panel.sent.filter((m) => isType("gridReady")(m)).map((m) => m.messageIndex);
      assert.ok(drawnIndexes.length > 0, "the standard grid was drawn");
      assert.deepStrictEqual([...new Set(drawnIndexes)], [3], "only message 3 is drawn");
    } finally {
      await opened.close();
    }
  });
});
