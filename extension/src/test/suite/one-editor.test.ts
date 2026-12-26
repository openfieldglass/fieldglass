// One editor per file (#1055): the file's contents in a list beside the map.
//
// A file Fieldglass can draw opens as one tab: its messages, or its
// dimensions, coordinates, variables and attributes, in a list on the left,
// and the map of the field picked from it on the right. A file of one
// drawable field opens drawn; a file of many opens on the list with nothing
// decoded (the owner's decision on #1055, carrying #1526). A click on a row
// draws its field in the same tab and keeps the view (#1524), rows are
// buttons a keyboard reaches, and one that cannot be drawn says why (#1525).
// "Open in New Panel" keeps the separate render panel, for pinning or
// comparing.
//
// Every test opens the real editor through VS Code (`vscode.openWith`) and
// drives its real page through the driver in `real-panel.ts`.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import type { FieldglassEditorProvider } from "../../provider";
import { loadNative } from "../../native";
import { NO_MESSAGE_HEADING } from "../../render-panel";
import {
  answerToRender,
  marked,
  classicNetcdf,
  extensionPath,
  inventoryOf,
  isType,
  type Msg,
  openEditor,
  openReal,
  pageNumberOf,
  type PageState,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

const CRATES = path.join(extensionPath(), "..", "crates");
const drawnOrRefused = (m: Msg) => m && (m.type === "gridReady" || m.type === "gridError");
const MANUAL = { selector: 'input[name="range-mode"][value="manual"]', checked: true };

/** The extension's one-message GRIB2 fixture as parameter `number`, with its
 *  §5 reference value set to `reference`, so each copy has its own range. */
function field(number: number, reference: number): Buffer {
  const bytes = fs.readFileSync(path.join(extensionPath(), "src", "test", "fixtures", "regular_latlon_surface.grib2"));
  let at = 16;
  while (at + 5 <= bytes.length && bytes.toString("latin1", at, at + 4) !== "7777") {
    if (bytes[at + 4] === 4) bytes[at + 10] = number;
    if (bytes[at + 4] === 5) bytes.writeFloatBE(reference, at + 11);
    at += bytes.readUInt32BE(at);
  }
  return bytes;
}

/** The parameter name the addon reads in a one-message file. */
function parameterOf(bytes: Buffer): string {
  const native = loadNative();
  assert.ok(native, "native binding required");
  return native.open(bytes).message(0).parameter ?? "";
}

/** The extension's one-message GRIB2 fixture on a Lambert conformal grid. */
function lambert(): Buffer {
  return fs.readFileSync(path.join(extensionPath(), "src", "test", "fixtures", "eta_lambert_msg0.grib2"));
}

/** What the editor's page says about the message it draws: its heading and
 *  the line under it (which the PNG export's header repeats), the row the
 *  list marks, the projections its grid offers, which controls its grid
 *  shows, and whether Open in New Panel is offered. */
function aboutDrawn(state: PageState) {
  return {
    title: state.title,
    breadcrumb: state.breadcrumb,
    current: state.inventory?.rows.map((r) => r.current),
    projections: state.projectionOffers,
    controls: state.drawnControlsShown,
    openNewPanel: state.inventory?.openNewPanel?.shown,
  };
}

/** A Bi-Fourier message, which has no raster and can't be drawn. */
function bifourier(): Buffer {
  return fs.readFileSync(path.join(CRATES, "fieldglass-grib2", "tests", "fixtures", "bifourier_ellipse_ieee32.grib2"));
}

/** Every tab open, as `custom:<viewType>` for a custom editor and `webview`
 *  for a webview panel. */
function tabKinds(): string[] {
  return vscode.window.tabGroups.all.flatMap((g) => g.tabs).map((t) => {
    if (t.input instanceof vscode.TabInputCustom) return `custom:${t.input.viewType}`;
    if (t.input instanceof vscode.TabInputWebview) return "webview";
    return "other";
  });
}

/** Count the provider's renders, by the off-thread call that draws one. */
function countRenders(p: FieldglassEditorProvider): { count: () => number; restore: () => void } {
  const off = p.offThread;
  const run = off.run.bind(off);
  let n = 0;
  off.run = ((handle, method, args, signal) => {
    if (method === "renderGrid") n += 1;
    return run(handle, method, args, signal);
  }) as typeof off.run;
  return { count: () => n, restore: () => (off.run = run) };
}

interface Opened {
  panel: RealPanel;
  file: string;
  dir: string;
  close: () => Promise<void>;
}

/** Open `bytes`, written to a file named `name`, in the editor, as VS Code
 *  opens it, with the driver on its page. */
async function openFile(p: FieldglassEditorProvider, name: string, bytes: Buffer): Promise<Opened> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1055-"));
  const file = path.join(dir, name);
  fs.writeFileSync(file, bytes);
  const panel = await openReal(
    p,
    () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
    "editor",
  );
  return {
    panel,
    file,
    dir,
    close: async () => {
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** Click the list's row for message `index` and wait for its answer. */
async function pickMessage(panel: RealPanel, index: number): Promise<Msg> {
  // The editor opens drawing its first field (#2293): a pick of it, before
  // anything else is asked for, is that picture.
  const shown = panel.sent.filter(drawnOrRefused).pop();
  if (shown && shown.type === "gridReady" && shown.messageIndex === index) {
    return shown;
  }
  const from = panel.sent.length;
  await panel.drive([{ message: index }]);
  return panel.waitSent(drawnOrRefused, from, `message ${index} drawn`);
}

suite("One editor per file: the list beside the map (#1055)", function () {
  this.timeout(120_000);

  teardown(async () => {
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  });

  test("a GRIB file of one drawable field opens on its map, in one tab, with its list beside it", async () => {
    const p = await provider();
    const opened = await openFile(p, "one.grib2", Buffer.concat([field(0, 270), bifourier()]));
    try {
      const first = await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `drawn on open: ${first.error ?? ""}`);
      assert.strictEqual(first.messageIndex, 0);
      const state = await opened.panel.drive([]);
      const inv = state.inventory;
      assert.ok(inv, "the editor's page has the list");
      assert.ok(inv.shown, "the list is on screen");
      assert.match(inv.label, /^GRIB Edition 2 · 2 messages$/);
      assert.deepStrictEqual(inv.sections.map((s) => s.id), ["messages"]);
      assert.strictEqual(inv.rows.length, 2);
      // The drawable message is a button, marked as the field drawn.
      // A message in a group of its own is the group's row (#2293).
      assert.deepStrictEqual(inv.rows[0].button, { tag: "button", type: "button", message: "0", variable: null, group: "0" });
      assert.strictEqual(inv.rows[0].current, true);
      assert.strictEqual(inv.cursor, "pointer", "a row looks clickable (#1525)");
      // The Bi-Fourier message says why it can't be drawn, in its row (#1525).
      assert.strictEqual(inv.rows[1].button, null);
      assert.strictEqual(inv.rows[1].reason, "Holds bi-Fourier coefficients, which Fieldglass doesn't draw.");
      assert.strictEqual(inv.rows[1].notDrawn?.text, "Not drawn", "marked apart from the reason (#2389)");
      // Every column of the old message table is in a message's details,
      // its number first, which the row no longer leads with (#2309).
      assert.deepStrictEqual(
        inv.rows[0].details.map(([k]) => k),
        ["Message", "Parameter", "Short name", "Units", "Level", "Level type", "Reference time", "Forecast", "Grid", "Size", "Bounds (lat,lon)", "Packing", "Center"],
      );
      // One tab: the editor. No render panel was opened beside it.
      assert.deepStrictEqual(tabKinds(), ["custom:fieldglass.viewer"]);
      assert.ok(inv.openNewPanel?.shown, "Open in New Panel is offered while a field is drawn");
    } finally {
      await opened.close();
    }
  });

  test("a GRIB file of many fields opens on its list, then draws its first; a pick draws in place", async () => {
    const p = await provider();
    const renders = countRenders(p);
    const opened = await openFile(p, "many.grib2", Buffer.concat([field(0, 270), field(2, 5), field(3, 900)]));
    try {
      // The list is up at once, and the first field is drawn after it, with
      // no click (#2293, the owner's judgement of #1055).
      const first = await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
      assert.strictEqual(first.messageIndex, 0);
      await opened.panel.pageTimer(500);
      assert.strictEqual(renders.count(), 1, "one render on open, of the first field");
      let state = await opened.panel.drive([]);
      assert.notStrictEqual(state.title, NO_MESSAGE_HEADING);
      assert.ok(state.inventory, "the list is there");
      assert.deepStrictEqual(state.inventory.rows.map((r) => r.current), [true, false, false]);

      const drawn = await pickMessage(opened.panel, 1);
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      assert.strictEqual(drawn.messageIndex, 1);
      assert.strictEqual(renders.count(), 2, "one more render, of the message picked");
      state = await opened.panel.drive([]);
      assert.deepStrictEqual(state.inventory?.rows.map((r) => r.current), [false, true, false]);
      assert.notStrictEqual(state.title, NO_MESSAGE_HEADING);
      assert.deepStrictEqual(tabKinds(), ["custom:fieldglass.viewer"], "drawn in the editor's own tab");
    } finally {
      renders.restore();
      await opened.close();
    }
  });

  test("picking another message keeps the view; an Auto range refills and a Manual one stays (#1524)", async () => {
    const p = await provider();
    const opened = await openFile(p, "view.grib2", Buffer.concat([field(0, 270), field(2, 5), field(3, 900)]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      await pickMessage(panel, 0);
      const viewed = marked(panel);
      await panel.drive([
        { id: "picker-projection", value: "equirectangular" },
        { id: "picker-colormap", value: "plasma" },
        { id: "overlay-coastlines", checked: true },
        { id: "overlay-contours", checked: true },
      ]);
      // Each change asks for a render: take the last's answer, not the first (#2349).
      assert.strictEqual((await answerToRender(panel, viewed, "the view drawn")).type, "gridReady");
      let from = panel.sent.length;
      await panel.drive([{ id: "zoom-in", click: true }]);
      const zoomed = await panel.waitSent(isType("gridReady"), from, "zoomed in");
      const kept = ["picker-projection", "picker-colormap", "overlay-coastlines", "overlay-contours", "radio:bounds-mode",
        "bounds-lat-min", "bounds-lat-max", "bounds-lon-min", "bounds-lon-max"];
      const pick = (c: Record<string, string | boolean>) => Object.fromEntries(kept.map((k) => [k, c[k]]));
      const before = pick(await panel.controls());
      assert.strictEqual(before["radio:bounds-mode"], "manual", "the zoom is a window of its own");

      const second = await pickMessage(panel, 2);
      assert.strictEqual(second.type, "gridReady", `${second.error ?? ""}`);
      assert.strictEqual(second.messageIndex, 2);
      assert.deepStrictEqual(pick(await panel.controls()), before, "projection, colormap, overlays, contours and zoom kept");
      assert.deepStrictEqual(
        [second.options.latMin, second.options.latMax, second.options.lonMin, second.options.lonMax],
        [zoomed.options.latMin, zoomed.options.latMax, zoomed.options.lonMin, zoomed.options.lonMax],
        "drawn in the same window",
      );
      // The range is on Auto, so its ends are the new field's.
      let state = await panel.drive([]);
      assert.ok(second.usedMin > 800, `the second field's own range: ${second.usedMin}`);
      assert.ok(
        Math.abs(Number(state.rangeFields[0]) - second.usedMin) < 0.01 && Math.abs(Number(state.rangeFields[1]) - second.usedMax) < 0.01,
        `the ends refilled: ${state.rangeFields}`,
      );

      // A Manual range the user typed stays for the next message.
      const typed = marked(panel);
      await panel.drive([MANUAL, { id: "range-min", value: 850 }, { id: "range-max", value: 990 }]);
      // Each change asks for a render: take the last's answer, not the first (#2349).
      assert.strictEqual((await answerToRender(panel, typed, "the typed range drawn")).type, "gridReady");
      const third = await pickMessage(panel, 1);
      assert.strictEqual(third.type, "gridReady", `${third.error ?? ""}`);
      assert.deepStrictEqual([third.options.rangeMin, third.options.rangeMax], [850, 990]);
      state = await panel.drive([]);
      assert.deepStrictEqual(state.rangeFields, ["850", "990"]);
    } finally {
      await opened.close();
    }
  });

  test("a GRIB pick draws in place: the page is not written again", async () => {
    const p = await provider();
    const opened = await openFile(p, "inplace.grib2", Buffer.concat([field(0, 270), field(2, 5), field(3, 900)]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      let written = 0;
      const watch = () => panel.onNextWrite(() => {
        written += 1;
        watch();
      });
      watch();
      const html = panel.html();
      for (const index of [1, 2, 0]) {
        const drawn = await pickMessage(panel, index);
        assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
        assert.strictEqual(drawn.messageIndex, index);
        // The answer brings what the page needs of the message it moved to.
        assert.strictEqual(drawn.picked?.index, index, "the message picked comes with its answer");
      }
      assert.strictEqual(written, 0, "no pick wrote the page again");
      assert.strictEqual(panel.html(), html, "the page is the one written on open");
      const state = await panel.drive([]);
      assert.deepStrictEqual(state.inventory?.rows.map((r) => r.current), [true, false, false], "the list marks the message drawn");
      assert.ok(state.title.startsWith(`${parameterOf(field(0, 270))} · `), state.title);
      assert.match(state.breadcrumb, /^inplace\.grib2 › message \d+ › /, "the breadcrumb is the message's");
    } finally {
      await opened.close();
    }
  });

  test("of two picks made at once, the second is drawn", async () => {
    const p = await provider();
    const opened = await openFile(p, "twice.grib2", Buffer.concat([field(0, 270), field(2, 5), field(3, 900)]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      const row = (i: number) => `#inventory button.inv-draw[data-message-index="${i}"]`;
      const from = panel.sent.length;
      // The order the provider heard the page's requests and sent its
      // answers in, which neither list keeps alone.
      const heard: Array<{ asked?: Msg; answered?: Msg }> = [];
      const record = (list: Msg[], entry: (m: Msg) => { asked?: Msg; answered?: Msg }) => {
        const push = list.push.bind(list);
        list.push = (...ms: Msg[]) => {
          for (const m of ms) heard.push(entry(m));
          return push(...ms);
        };
      };
      record(panel.received, (m) => ({ asked: m }));
      record(panel.sent, (m) => ({ answered: m }));
      // Both clicks in one turn of the page, before either is answered.
      await panel.drive([{ selector: row(1), click: true }, { selector: row(2), click: true }]);
      const drawn = await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 2, from, "message 2 drawn");
      assert.strictEqual(drawn.picked?.index, 2);
      // Long enough for an answer to the first to have come.
      await panel.pageTimer(500);
      const answers = panel.sent.slice(from).filter(drawnOrRefused);
      assert.strictEqual(answers[answers.length - 1], drawn, "the second is answered last");
      // The first is not answered once the second has reached the provider,
      // which drops it then. It may be drawn before, as `answerToRender`
      // says an older answer may: the two picks reach the provider as two
      // messages, and the full suite on VS Code 1.85 saw the first answered
      // as well. The page drops that answer by its seq, as below (#2125).
      const second = heard.findIndex((e) => e.asked?.seq === drawn.seq);
      assert.ok(second >= 0, "the second request is heard");
      for (const early of answers.slice(0, -1)) {
        assert.strictEqual(early.messageIndex, 1, "only the first is answered besides");
        assert.ok(heard.findIndex((e) => e.answered === early) < second, "and only before the second is heard");
      }
      const state = await panel.drive([]);
      assert.ok(state.title.startsWith(`${parameterOf(field(3, 900))} · `), state.title);
      assert.deepStrictEqual(state.inventory?.rows.map((r) => r.current), [false, false, true]);
    } finally {
      await opened.close();
    }
  });

  test("a page loaded again after a pick labels, marks and places the message picked", async () => {
    const p = await provider();
    const opened = await openFile(p, "shown.grib2", Buffer.concat([field(0, 270), lambert()]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      await pickMessage(panel, 0);
      const onFirst = aboutDrawn(await panel.drive([]));
      const drawn = await pickMessage(panel, 1);
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      const onLambert = aboutDrawn(await panel.drive([]));
      assert.notStrictEqual(onLambert.breadcrumb, onFirst.breadcrumb, "the two messages read differently");
      assert.deepStrictEqual(onLambert.current, [false, true]);

      // The tab hidden and shown again loads the page from the HTML written
      // on open, which knew only message 0.
      const from = panel.sent.length;
      await panel.hideShow();
      const again = await panel.waitSent(drawnOrRefused, from, "the page shown again drawn");
      assert.strictEqual(again.type, "gridReady", `${again.error ?? ""}`);
      assert.strictEqual(again.messageIndex, 1);
      await panel.pageTimer(200);
      assert.deepStrictEqual(aboutDrawn(await panel.drive([])), onLambert, "heading, row, grid and Open in New Panel are message 1's");
    } finally {
      await opened.close();
    }
  });

  test("a pick and a control changed with it are drawn together, and the row before can be picked back", async () => {
    const p = await provider();
    const opened = await openFile(p, "together.grib2", Buffer.concat([field(0, 270), lambert()]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      await pickMessage(panel, 0);
      const onFirst = aboutDrawn(await panel.drive([]));
      await pickMessage(panel, 1);
      const onLambert = aboutDrawn(await panel.drive([]));
      await pickMessage(panel, 0);

      // The click and the colormap in one turn of the page: the colormap's
      // render supersedes the pick's, and is the one answered.
      let from = panel.sent.length;
      await panel.drive([
        { selector: `#inventory button.inv-draw[data-message-index="1"]`, click: true },
        { id: "picker-colormap", value: "plasma" },
      ]);
      const drawn = await panel.waitSent(
        (m) => isType("gridReady")(m) && m.messageIndex === 1 && m.options.colormap === "plasma",
        from,
        "message 1 in plasma",
      );
      assert.ok(drawn, "drawn");
      await panel.pageTimer(200);
      assert.deepStrictEqual(aboutDrawn(await panel.drive([])), onLambert, "heading, row, grid and Open in New Panel are message 1's");

      // Message 0's row draws message 0 again.
      from = panel.sent.length;
      await panel.drive([{ selector: `#inventory button.inv-draw[data-message-index="0"]`, click: true }]);
      const back = await panel.waitSent(drawnOrRefused, from, "message 0 drawn again");
      assert.strictEqual(back.type, "gridReady", `${back.error ?? ""}`);
      assert.strictEqual(back.messageIndex, 0);
      assert.deepStrictEqual(aboutDrawn(await panel.drive([])), onFirst);
    } finally {
      await opened.close();
    }
  });

  test("a V chosen for the message drawn stays through its other renders, and through a pick on its grid (#1048)", async () => {
    const p = await provider();
    const opened = await openFile(p, "vee.grib2", Buffer.concat([field(0, 270), field(2, 5), field(3, 900), lambert()]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      // The editor opens drawing message 0 (#2293), written with V on the
      // first message, as a page with no pair to start on is (#1843).
      await pickMessage(panel, 0);
      assert.strictEqual((await panel.controls())["vector-field-v"], "0", "V starts on the first message");
      let from = panel.sent.length;
      await panel.drive([{ id: "vector-field-v", value: "2" }, { id: "picker-colormap", value: "plasma" }]);
      await panel.waitSent((m) => isType("gridReady")(m) && m.options.colormap === "plasma", from, "drawn in plasma");
      from = panel.sent.length;
      await panel.drive([{ id: "picker-colormap", value: "viridis" }]);
      await panel.waitSent((m) => isType("gridReady")(m) && m.options.colormap === "viridis", from, "drawn in viridis");
      assert.strictEqual((await panel.controls())["vector-field-v"], "2", "the V chosen stays");
      assert.strictEqual((await panel.controls())["vector-field-u"], "0", "U starts on the message drawn");
      // The arrows' pair is the user's, whatever the map colors (#1048): a
      // message on the same grid keeps it.
      await pickMessage(panel, 2);
      const kept = await panel.controls();
      assert.strictEqual(kept["vector-field-u"], "0", "another message on the grid keeps U");
      assert.strictEqual(kept["vector-field-v"], "2", "and V");
      // A message on another grid starts them afresh: U on itself, V on the
      // first message that is not it.
      await pickMessage(panel, 3);
      const afresh = await panel.controls();
      assert.strictEqual(afresh["vector-field-u"], "3", "another grid starts U afresh");
      assert.strictEqual(afresh["vector-field-v"], "0", "and V");
    } finally {
      await opened.close();
    }
  });

  test("a message's reason in the list is the refusal a pick of it gets", async () => {
    const p = await provider();
    const opened = await openFile(p, "refused.grib2", Buffer.concat([field(0, 270), bifourier()]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      const before = await panel.drive([]);
      const reason = before.inventory?.rows[1].reason;
      assert.ok(reason, "the list says why message 1 can't be drawn");
      // The row is not a button, so the page can't ask; a page that did would
      // be refused.
      const from = panel.sent.length;
      await panel.sendAsPage({ type: "rerenderRequest", page: pageNumberOf(panel.html()), seq: 900, message: 1 });
      const refusal = await panel.waitSent((m) => drawnOrRefused(m) && m.seq === 900, from, "the refusal");
      assert.strictEqual(refusal.type, "gridError");
      // The status line says what the row says (#2389).
      assert.strictEqual(refusal.error, reason, "the list and the refusal agree");
      assert.strictEqual(refusal.picked, undefined, "and nothing moved");
      const after = await panel.drive([]);
      assert.deepStrictEqual(after.inventory?.rows.map((r) => r.current), [true, false], "message 0 is still the one drawn");
    } finally {
      await opened.close();
    }
  });

  test("the list works from the keyboard: arrows move between rows, and the focus stays on the row picked", async () => {
    const p = await provider();
    const opened = await openFile(p, "keys.grib2", Buffer.concat([field(0, 270), bifourier(), field(2, 5)]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      const row = (i: number) => `#inventory button.inv-draw[data-message-index="${i}"]`;
      let state = await panel.drive([{ selector: row(0), focus: true }, { selector: row(0), key: "ArrowDown" }]);
      // The Bi-Fourier row has no button, so Down goes on to message 2.
      assert.strictEqual(state.inventory?.focusedRow, "2");
      state = await panel.drive([{ selector: row(2), key: "Home" }]);
      assert.strictEqual(state.inventory?.focusedRow, "0");
      state = await panel.drive([{ selector: row(0), key: "End" }]);
      assert.strictEqual(state.inventory?.focusedRow, "2");
      // A row is a button, so Enter or Space presses it; a press here is a
      // click with the focus on it. The message is drawn in place, so the
      // focus stays on the row.
      const from = panel.sent.length;
      await panel.drive([{ selector: row(2), click: true }]);
      const drawn = await panel.waitSent(drawnOrRefused, from, "message 2 drawn");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      state = await panel.drive([]);
      assert.strictEqual(state.inventory?.focusedRow, "2", "the focus is back on the row picked");
      assert.strictEqual(state.inventory?.rows[2].current, true);
    } finally {
      await opened.close();
    }
  });

  test("the list is left of the map, and above it in a narrow editor, where the map keeps the width", async () => {
    const p = await provider();
    const opened = await openFile(p, "narrow.grib2", Buffer.concat([field(0, 270), field(2, 5)]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      await pickMessage(panel, 0);
      let state = await panel.drive([]);
      let inv = state.inventory?.box;
      let map = state.layout.renderArea;
      assert.ok(inv && map, "the list and the map are on screen");
      assert.ok(inv.right <= map.left, `the list is left of the map: ${JSON.stringify({ inv, map })}`);

      // A narrow editor, as a user drags its edge.
      state = await panel.drive([{ id: "body", width: "480px" }]);
      inv = state.inventory?.box;
      map = state.layout.renderArea;
      assert.ok(inv && map, "the list and the map are on screen");
      assert.ok(inv.bottom <= map.top, `the list is above the map: ${JSON.stringify({ inv, map })}`);
      assert.ok(inv.right - inv.left <= 480 + 1, `the list fits the width: ${JSON.stringify(inv)}`);
      assert.ok(map.right - map.left >= 400, `the map keeps the width: ${JSON.stringify(map)}`);
    } finally {
      await opened.close();
    }
  });

  test("Open in New Panel opens the field drawn in a panel of its own, from the editor's view", async () => {
    const p = await provider();
    const opened = await openFile(p, "pin.grib2", Buffer.concat([field(0, 270), field(2, 5)]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      await pickMessage(panel, 1);
      const viewed = marked(panel);
      await panel.drive([
        { id: "picker-projection", value: "mollweide" },
        { id: "picker-colormap", value: "plasma" },
        { id: "overlay-coastlines", checked: true },
      ]);
      // Each change asks for a render: take the last's answer, not the first (#2349).
      assert.strictEqual((await answerToRender(panel, viewed, "the view drawn")).type, "gridReady");
      const pinned = await openReal(p, () => panel.drive([{ id: "open-new-panel", click: true }]).then(() => undefined));
      try {
        const drawn = await pinned.waitSent(drawnOrRefused, 0, "the new panel's render");
        assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
        assert.strictEqual(drawn.messageIndex, 1, "the message the editor draws");
        assert.strictEqual(drawn.options.projection, "mollweide", "the editor's view");
        const controls = await pinned.controls();
        assert.strictEqual(controls["picker-colormap"], "plasma");
        assert.strictEqual(controls["overlay-coastlines"], true);
        const state = await pinned.drive([]);
        assert.strictEqual(state.inventory, null, "a panel of its own has no list");
        assert.match(pinned.title(), /^msg 1 .* — pin\.grib2$|msg 1/);
        assert.deepStrictEqual(tabKinds().sort(), ["custom:fieldglass.viewer", "webview"]);
        // The editor goes on drawing on its own.
        const back = await pickMessage(panel, 0);
        assert.strictEqual(back.type, "gridReady");
        assert.strictEqual(pinned.sent.filter(isType("gridReady")).length, 1, "the pinned panel is not moved");
      } finally {
        pinned.dispose();
      }
    } finally {
      await opened.close();
    }
  });

  test("a NetCDF file of many variables opens on an xarray-style list, drawing its first; a pick draws in place", async () => {
    const p = await provider();
    const bytes = classicNetcdf(
      [["lat", 3], ["lon", 4]],
      [
        { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-10, 0, 10] },
        { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 90, 180, 270] },
        { name: "t", dims: ["lat", "lon"], attrs: { units: "K", long_name: "temperature" }, values: Array.from({ length: 12 }, (_, k) => 270 + k) },
        { name: "q", dims: ["lat", "lon"], attrs: { units: "kg kg-1" }, values: Array.from({ length: 12 }, (_, k) => k / 100) },
      ],
    );
    const renders = countRenders(p);
    const opened = await openFile(p, "two.nc", bytes);
    const { panel } = opened;
    try {
      // Its first variable is drawn once the list is up (#2293).
      const first = await panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
      await panel.pageTimer(500);
      assert.strictEqual(renders.count(), 1, "one render on open, of the first variable");
      let state = await panel.drive([]);
      assert.strictEqual(state.sliceVariable, "t");
      const inv = state.inventory;
      assert.ok(inv);
      assert.deepStrictEqual(inv.sections.map((s) => s.title), ["Dimensions", "Coordinates", "Data variables"]);
      assert.deepStrictEqual(inv.sections[0].chips, ["lat: 3", "lon: 4"]);
      const named = (n: string) => inv.rows.find((r) => r.name === n)!;
      assert.deepStrictEqual(inv.rows.map((r) => [r.section, r.name]), [
        ["coordinates", "lat"], ["coordinates", "lon"], ["variables", "t"], ["variables", "q"],
      ]);
      assert.ok(named("t").button && named("q").button, "each variable is a button");
      assert.strictEqual(named("lat").button, null, "a 1-D coordinate can't be drawn");
      // Under Coordinates its place says what it is, so it is marked "Not
      // drawn" with no line of its own (#2389).
      assert.strictEqual(named("lat").reason, "", "no line under Coordinates");
      assert.strictEqual(named("lat").notDrawn?.text, "Not drawn", "and is marked");
      assert.match(named("t").meta, /\(lat, lon\)/);
      assert.ok(named("t").details.some(([k, v]) => k === "long_name" && v === "temperature"), "its attributes are in its details");

      const from = panel.sent.length;
      await panel.drive([{ selector: `#inventory button.inv-draw[data-variable-index="${named("q").button!.variable}"]`, click: true }]);
      const drawn = await panel.waitSent(drawnOrRefused, from, "q drawn");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      assert.strictEqual(String(drawn.slice.variableIndex), named("q").button!.variable);
      state = await panel.drive([]);
      assert.strictEqual(state.sliceVariable, "q", "the Variable picker follows");
      assert.deepStrictEqual(state.inventory?.rows.filter((r) => r.current).map((r) => r.name), ["q"]);
      // The drawer's Variable picker draws in place too, and the list follows.
      const again = panel.sent.length;
      await panel.drive([{ id: "slice-variable", value: named("t").button!.variable! }]);
      await panel.waitSent(isType("gridReady"), again, "t drawn");
      state = await panel.drive([]);
      assert.deepStrictEqual(state.inventory?.rows.filter((r) => r.current).map((r) => r.name), ["t"]);
      assert.deepStrictEqual(tabKinds(), ["custom:fieldglass.viewer"]);
    } finally {
      renders.restore();
      await opened.close();
    }
  });

  // Why a variable can't be read was only a tooltip on a row that takes no
  // focus, which neither a keyboard nor a screen reader reaches. It is now the
  // first of the row's Details, behind a summary the keyboard focuses, and the
  // row's own line says it once (#2057). Read from the page as drawn.
  test("an unreadable variable's row says why once, and its Details hold the read's refusal", async () => {
    const p = await provider();
    const bytes = fs.readFileSync(path.join(extensionPath(), "src", "test", "fixtures", "hdf5_scale_offset_listing.h5"));
    const opened = await openFile(p, "packed.nc", bytes);
    try {
      await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      const state = await opened.panel.drive([]);
      const inv = state.inventory;
      assert.ok(inv, "the editor's page has the list");
      const rows = inv.rows;
      for (const [name, section] of [["packed", "variables"], ["x", "coordinates"]] as const) {
        const row = rows.find((r) => r.name === name);
        assert.ok(row, `${name} is listed`);
        assert.strictEqual(row.section, section, `${name} is in its place`);
        assert.strictEqual(row.button, null, `${name} has no Draw button`);
        assert.strictEqual(row.reason, 'Stored with the "scaleoffset" filter, which Fieldglass doesn\'t read.', `${name} says why once`);
        assert.strictEqual(row.details[0]?.[0], "Reason", `${name}'s Details open on the reason`);
        assert.match(row.details[0]?.[1] ?? "", /HDF5 filter id 6/, `${name}'s Details hold the read's refusal`);
      }
      assert.ok(!inv.sections.some((s) => s.id === "not-read"), "nothing is under Not read");
    } finally {
      await opened.close();
    }
  });

  // A virtual dataset was offered to draw, and drawing it ended in "render
  // failed" (#2444). It is listed under its place with no Draw button, the
  // plain reason for its code, and the read's refusal in its Details; the
  // field beside it still draws.
  test("a virtual dataset's row says Fieldglass doesn't read it, and the field beside it draws", async () => {
    const p = await provider();
    const bytes = fs.readFileSync(path.join(CRATES, "fieldglass-netcdf", "tests", "fixtures", "hdf5_virtual_dataset.h5"));
    const opened = await openFile(p, "mosaic.h5", bytes);
    try {
      const first = await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
      const state = await opened.panel.drive([]);
      const rows = state.inventory?.rows ?? [];
      const mosaic = rows.find((r) => r.name === "mosaic");
      assert.ok(mosaic, "mosaic is listed");
      assert.strictEqual(mosaic.section, "variables", "in its place");
      assert.strictEqual(mosaic.button, null, "no Draw button");
      assert.strictEqual(
        mosaic.reason,
        "A virtual dataset, which libhdf5 builds from other datasets and Fieldglass doesn't read.",
      );
      assert.strictEqual(mosaic.details[0]?.[0], "Reason");
      assert.match(mosaic.details[0]?.[1] ?? "", /virtual dataset layout \(class 3\) is not read/);
      for (const name of ["east", "field", "west"]) {
        assert.ok(rows.find((r) => r.name === name)?.button, `${name} can be drawn`);
      }
    } finally {
      await opened.close();
    }
  });

  test("a NetCDF file of one variable opens drawn", async () => {
    const p = await provider();
    const bytes = classicNetcdf(
      [["y", 2], ["x", 3]],
      [{ name: "z", dims: ["y", "x"], attrs: { units: "m" }, values: [1, 2, 3, 4, 5, 6] }],
    );
    const opened = await openFile(p, "one.nc", bytes);
    try {
      const first = await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
      const state = await opened.panel.drive([]);
      assert.deepStrictEqual(state.inventory?.rows.filter((r) => r.current).map((r) => r.name), ["z"]);
    } finally {
      await opened.close();
    }
  });

  test("a Zarr store's page has the same list, and opens drawing its first of many variables", async () => {
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1055-"));
    const store = path.join(dir, "two.zarr");
    fs.mkdirSync(store);
    fs.writeFileSync(path.join(store, ".zgroup"), JSON.stringify({ zarr_format: 2 }));
    const array = (name: string, dims: string[], shape: number[], values: number[]) => {
      const at = path.join(store, name);
      fs.mkdirSync(at);
      fs.writeFileSync(path.join(at, ".zarray"), JSON.stringify({
        zarr_format: 2, shape, chunks: shape, dtype: "<f4", compressor: null, fill_value: null, order: "C", filters: null,
      }));
      fs.writeFileSync(path.join(at, ".zattrs"), JSON.stringify({ _ARRAY_DIMENSIONS: dims }));
      const bytes = Buffer.alloc(values.length * 4);
      values.forEach((v, i) => bytes.writeFloatLE(v, i * 4));
      fs.writeFileSync(path.join(at, shape.map(() => "0").join(".")), bytes);
    };
    array("lat", ["lat"], [3], [-10, 0, 10]);
    array("lon", ["lon"], [4], [0, 90, 180, 270]);
    array("a", ["lat", "lon"], [3, 4], Array.from({ length: 12 }, (_, k) => k));
    array("b", ["lat", "lon"], [3, 4], Array.from({ length: 12 }, (_, k) => 100 - k));
    const renders = countRenders(p);
    const panel = await openReal(p, () => p.openZarrStore(vscode.Uri.file(store)));
    try {
      const first = await panel.waitSent(drawnOrRefused, 0, "the first answer");
      // Its first variable is drawn once the list is up (#2293).
      assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
      assert.strictEqual(String(first.slice.variableIndex), String((await panel.drive([])).inventory!.rows.find((r) => r.name === "a")!.button!.variable));
      assert.strictEqual(renders.count(), 1, "one render on open, of the first variable");
      assert.strictEqual(panel.title(), "two.zarr", "the tab names the store");
      let state = await panel.drive([]);
      const inv = state.inventory;
      assert.ok(inv);
      assert.deepStrictEqual(inv.sections.map((s) => s.id), ["dimensions", "coordinates", "variables"]);
      const b = inv.rows.find((r) => r.name === "b")!;
      const from = panel.sent.length;
      await panel.drive([{ selector: `#inventory button.inv-draw[data-variable-index="${b.button!.variable}"]`, click: true }]);
      const drawn = await panel.waitSent(drawnOrRefused, from, "b drawn");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      state = await panel.drive([]);
      assert.deepStrictEqual(state.inventory?.rows.filter((r) => r.current).map((r) => r.name), ["b"]);
      assert.strictEqual(panel.title(), "two.zarr", "the tab still names the store");

      // The store has no editor, and its page answers Open in New Panel
      // itself: b, in a panel of its own, named for it.
      const pinned = await openReal(p, () => panel.drive([{ id: "open-new-panel", click: true }]).then(() => undefined));
      try {
        const own = await pinned.waitSent(drawnOrRefused, 0, "the new panel's render");
        assert.strictEqual(own.type, "gridReady", `${own.error ?? ""}`);
        assert.strictEqual(String(own.slice.variableIndex), b.button!.variable);
        assert.strictEqual(pinned.title(), "b · two.zarr");
        assert.strictEqual((await pinned.drive([])).inventory, null, "a panel of its own has no list");
      } finally {
        pinned.dispose();
      }
    } finally {
      renders.restore();
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a NetCDF pick keeps the view, and an Auto window follows a field on another domain (#1524)", async () => {
    const p = await provider();
    const bytes = classicNetcdf(
      [["lat", 3], ["lon", 4], ["lat2", 3], ["lon2", 4]],
      [
        { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-10, 0, 10] },
        { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 10, 20, 30] },
        { name: "lat2", dims: ["lat2"], attrs: { units: "degrees_north" }, values: [40, 50, 60] },
        { name: "lon2", dims: ["lon2"], attrs: { units: "degrees_east" }, values: [100, 110, 120, 130] },
        { name: "a", dims: ["lat", "lon"], attrs: { units: "K" }, values: Array.from({ length: 12 }, (_, k) => 270 + k) },
        { name: "b", dims: ["lat2", "lon2"], attrs: { units: "K" }, values: Array.from({ length: 12 }, (_, k) => 900 + k) },
      ],
    );
    const opened = await openFile(p, "domains.nc", bytes);
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      const variable = (name: string) => inventoryOf(panel.html())!.rows.find((r) => r.name === name)!.draws!;
      const pickVariable = async (name: string) => {
        const from = panel.sent.length;
        await panel.drive([{ selector: `#inventory button.inv-draw[data-variable-index="${variable(name)}"]`, click: true }]);
        return panel.waitSent(drawnOrRefused, from, `${name} drawn`);
      };
      // The editor opens drawing a, its first (#2293).
      const opening = await panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(String(opening.slice?.variableIndex), String(variable("a")), "a is drawn on open");
      const viewed = marked(panel);
      await panel.drive([
        { id: "picker-projection", value: "equirectangular" },
        { id: "picker-colormap", value: "plasma" },
        { id: "overlay-coastlines", checked: true },
      ]);
      // Each change asks for a render: take the last's answer, not the first (#2349).
      assert.strictEqual((await answerToRender(panel, viewed, "the view drawn")).type, "gridReady");
      const view = ["picker-projection", "picker-colormap", "overlay-coastlines"];
      const bounds = ["radio:bounds-mode", "bounds-lat-min", "bounds-lat-max", "bounds-lon-min", "bounds-lon-max"];
      const pick = (c: Record<string, string | boolean>, keys: string[]) => Object.fromEntries(keys.map((k) => [k, c[k]]));
      const onA = await panel.controls();
      assert.strictEqual(onA["radio:bounds-mode"], "auto");
      assert.ok(Number(onA["bounds-lat-max"]) <= 15, `a's window: ${JSON.stringify(pick(onA, bounds))}`);

      // b lies far from a: on Auto the window is b's, and the view is kept.
      const b = await pickVariable("b");
      assert.strictEqual(b.type, "gridReady", `${b.error ?? ""}`);
      assert.strictEqual(b.options.projection, "equirectangular");
      const onB = await panel.controls();
      assert.deepStrictEqual(pick(onB, view), pick(onA, view), "projection, colormap and overlays kept");
      assert.strictEqual(onB["radio:bounds-mode"], "auto");
      assert.ok(
        Number(onB["bounds-lat-min"]) >= 35 && Number(onB["bounds-lon-min"]) >= 95,
        `the window refilled for b: ${JSON.stringify(pick(onB, bounds))}`,
      );

      // A zoom is a window of the user's own, and stays for the next pick.
      let from = panel.sent.length;
      await panel.drive([{ id: "zoom-in", click: true }]);
      const zoomed = await panel.waitSent(isType("gridReady"), from, "zoomed in");
      const before = await panel.controls();
      assert.strictEqual(before["radio:bounds-mode"], "manual");
      const back = await pickVariable("a");
      assert.strictEqual(back.type, "gridReady", `${back.error ?? ""}`);
      const after = await panel.controls();
      assert.deepStrictEqual(pick(after, [...view, ...bounds]), pick(before, [...view, ...bounds]), "the zoom is kept");
      assert.deepStrictEqual(
        [back.options.latMin, back.options.latMax, back.options.lonMin, back.options.lonMax],
        [zoomed.options.latMin, zoomed.options.latMax, zoomed.options.lonMin, zoomed.options.lonMax],
        "drawn in the same window",
      );
    } finally {
      await opened.close();
    }
  });

  test("a revert into a file with a field to draw makes the metadata page the map", async () => {
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1055-"));
    const file = path.join(dir, "reverted.grib2");
    fs.writeFileSync(file, bifourier());
    const editor = await openEditor(p, file);
    const opened: string[] = [];
    const origCreate = vscode.window.createWebviewPanel;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (vscode.window as any).createWebviewPanel = (...args: Parameters<typeof origCreate>) => {
      opened.push(String(args[1]));
      return origCreate(...args);
    };
    try {
      assert.match(editor.html(), /<table>/, "a file with nothing to draw opens on the metadata page");
      assert.strictEqual(inventoryOf(editor.html()), null);

      fs.writeFileSync(file, field(0, 270));
      await p.revertCustomDocument(editor.document, new vscode.CancellationTokenSource().token);
      const inv = inventoryOf(editor.html());
      assert.ok(inv, "the editor is the map, with the list beside it");
      assert.doesNotMatch(editor.html(), /<table>/, "and not the table");
      assert.deepStrictEqual(inv.rows.map((r) => r.draws), [0]);
      // The page asks for its field, and draws it in the editor.
      const from = editor.sent.length;
      editor.asksAgain();
      const drawn = await waitUntil(() => editor.sent.slice(from).find(drawnOrRefused), "the map's first answer");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      assert.strictEqual(drawn.messageIndex, 0);
      assert.deepStrictEqual(opened, [], "no second tab opened for it");
    } finally {
      vscode.window.createWebviewPanel = origCreate;
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a file with nothing to draw keeps the metadata page", async () => {
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1055-"));
    const file = path.join(dir, "flat.grib2");
    fs.writeFileSync(file, bifourier());
    let html = "";
    const orig = p.resolveCustomEditor;
    p.resolveCustomEditor = async (document, webviewPanel) => {
      await orig.call(p, document, webviewPanel);
      html = webviewPanel.webview.html;
    };
    try {
      await vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer");
      assert.match(html, /<table>/, "the message table");
      assert.doesNotMatch(html, /id="inventory"/);
    } finally {
      p.resolveCustomEditor = orig;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
