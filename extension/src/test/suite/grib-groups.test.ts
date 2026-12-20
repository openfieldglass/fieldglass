// A GRIB file listed by group, with sliders (#2293).
//
// The editor lists a GRIB file one row per group of messages (#2292): a
// parameter on one level type, with its levels, forecasts, members and runs
// as dimensions. A row draws its group's first message; the Data section
// then has a slider per dimension, labeled with its values, which redraws
// in place as it moves. A file of many fields opens drawing its first once
// the list is up, and a click before that is drawn wins (the owner's
// judgement of #1055). A NetCDF file with nothing to draw says so in its
// Variable picker.
//
// Every test opens the real editor through VS Code (`vscode.openWith`) and
// drives its real page through the driver in `real-panel.ts`.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import type { FieldglassEditorProvider } from "../../provider";
import { NO_VARIABLE_ENTRY, NOTHING_DRAWABLE } from "../../render-panel";
import { loadNative } from "../../native";
import {
  classicNetcdf,
  extensionPath,
  isType,
  type Msg,
  openReal,
  type PageState,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

const CRATES = path.join(extensionPath(), "..", "crates");
const GFS = path.join(CRATES, "fieldglass", "tests", "fixtures", "gfs_1p00_groups.grib2");
const NCEP_MEMBERS = path.join(CRATES, "fieldglass-grib1", "tests", "fixtures", "ensemble_member_ncep.grib1");
const drawnOrRefused = (m: Msg) => m && (m.type === "gridReady" || m.type === "gridError");

interface Opened {
  panel: RealPanel;
  file: string;
  close: () => Promise<void>;
}

/** Open `bytes`, written to a file named `name`, in the editor, as VS Code
 *  opens it, with the driver on its page. */
async function openFile(
  p: FieldglassEditorProvider,
  name: string,
  bytes: Buffer,
  presetState?: unknown,
): Promise<Opened> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2293-"));
  const file = path.join(dir, name);
  fs.writeFileSync(file, bytes);
  const panel = await openReal(
    p,
    () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
    "editor",
    { presetState },
  );
  return {
    panel,
    file,
    close: async () => {
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** The renders the provider runs, by the off-thread call that draws one,
 *  each with what it was asked to draw. With `hold`, the first is held until
 *  `release` is called, or its request is canceled. */
function watchRenders(p: FieldglassEditorProvider, hold = false) {
  const offThread = p.offThread;
  const run = offThread.run;
  const drawn: unknown[] = [];
  let release: () => void = () => undefined;
  let held = hold;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  (offThread as any).run = async (...call: Parameters<typeof run>) => {
    if (call[1] === "renderGrid") {
      drawn.push(call[2]);
      if (held) {
        held = false;
        const signal = call[3];
        await new Promise<void>((resolve) => {
          release = resolve;
          signal?.addEventListener("abort", () => resolve(), { once: true });
        });
        signal?.throwIfAborted();
      }
    }
    return run.apply(offThread, call);
  };
  return {
    drawn,
    release: () => release(),
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    restore: () => delete (offThread as any).run,
  };
}

/** Run `body` with VS Code's quick pick answered by `pick`, which sees the
 *  items offered. */
async function pickingWith<T>(
  pick: (items: vscode.QuickPickItem[]) => vscode.QuickPickItem | undefined,
  body: () => Thenable<T> | Promise<T>,
): Promise<{ result: T; offered: vscode.QuickPickItem[][] }> {
  const w = vscode.window as unknown as Record<string, unknown>;
  const real = w.showQuickPick;
  const offered: vscode.QuickPickItem[][] = [];
  w.showQuickPick = async (items: readonly vscode.QuickPickItem[] | Thenable<readonly vscode.QuickPickItem[]>) => {
    const list = [...(await items)];
    offered.push(list);
    return pick(list);
  };
  try {
    return { result: await body(), offered };
  } finally {
    w.showQuickPick = real;
  }
}

/** The GFS cut's messages, each as its own bytes. */
function gribMessages(bytes: Buffer): Buffer[] {
  const out: Buffer[] = [];
  let at = 0;
  while (at + 16 <= bytes.length && bytes.toString("latin1", at, at + 4) === "GRIB") {
    const length = Number(bytes.readBigUInt64BE(at + 8));
    out.push(Buffer.from(bytes.subarray(at, at + length)));
    at += length;
  }
  return out;
}

/** A GRIB2 message with its first surface's value set to `value` (§4
 *  octets 25-28, template 4.0), its type and scale left as they are. */
function atHeight(message: Buffer, value: number): Buffer {
  const out = Buffer.from(message);
  let at = 16;
  while (at + 5 <= out.length && out.toString("latin1", at, at + 4) !== "7777") {
    if (out[at + 4] === 4) out.writeUInt32BE(value, at + 24);
    at += out.readUInt32BE(at);
  }
  return out;
}

/** Move the group's slider `dim` to `value`, as a user lets go of it. */
async function slide(panel: RealPanel, dim: number, value: number): Promise<PageState> {
  return panel.drive([{ selector: `#group-dims input[data-gdim="${dim}"]`, value }]);
}

suite("A GRIB file listed by group, with sliders (#2293)", function () {
  this.timeout(120_000);

  test("the GFS file lists one row per group, and opens drawing the first group's first message without a click", async () => {
    const p = await provider();
    const renders = watchRenders(p);
    const opened = await openFile(p, "gfs.grib2", fs.readFileSync(GFS));
    try {
      const first = await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `drawn on open, not ${first.error ?? ""}`);
      assert.strictEqual(first.messageIndex, 0, "the first group at its first cell: TMP 1000 hPa");
      assert.strictEqual(renders.drawn.length, 1, "one render, with no click");
      const state = await opened.panel.drive([]);
      const inv = state.inventory!;
      assert.strictEqual(inv.label, "GRIB Edition 2 · 37 messages");
      assert.deepStrictEqual(inv.sections.map((s) => s.title), ["Fields"]);
      const groups = loadNative()!.open(fs.readFileSync(GFS)).messageGroups();
      assert.strictEqual(inv.rows.length, groups.length, "one row per group");
      assert.strictEqual(inv.rows.length, 13);
      // A group of several names what it spans; a group of one is the
      // message's own row, as before groups.
      assert.deepStrictEqual(
        { name: inv.rows[0].name, meta: inv.rows[0].meta, message: inv.rows[0].button?.message, group: inv.rows[0].button?.group },
        { name: "Temperature · Isobaric surface (hPa)", meta: "TMP · 4 levels · +24h", message: "0", group: "0" },
      );
      assert.strictEqual(inv.rows[1].name, "#4 TMP", "TMP at 2 m is a row of its own, as it was");
      const rh = inv.rows.find((r) => r.name.startsWith("Relative humidity"));
      assert.ok(rh, "the humidity group is listed");
      assert.strictEqual(rh.meta, "RH · 7 levels × 4 forecasts × 2 runs");
      assert.strictEqual(rh.button?.message, String(groups[8].cells[0].message), "it draws its first cell");
      // Details list the group's messages.
      const details = new Map(inv.rows[0].details);
      assert.deepStrictEqual(["#0", "#1", "#2", "#3"].map((k) => details.has(k)), [true, true, true, true]);
      assert.match(details.get("#2") ?? "", /500/);
      assert.deepStrictEqual(inv.rows.map((r) => r.current), inv.rows.map((_, i) => i === 0), "the first row is marked drawn");
      // The sliders are the group's, at the message drawn.
      const steppers = state.groupSteppers!;
      assert.ok(steppers.shown, "the level slider is on screen");
      assert.strictEqual(steppers.label, "Temperature · Isobaric surface (hPa)");
      assert.deepStrictEqual(
        steppers.sliders.map(({ name, value, max, valueText, label, text, place }) => ({ name, value, max, valueText, label, text, place })),
        [{ name: "Level", value: 0, max: 3, valueText: "1000 hPa", label: "Level", text: "1000 hPa", place: "(1 of 4)" }],
      );
    } finally {
      renders.restore();
      await opened.close();
    }
  });

  test("moving the level slider on isobaric temperature redraws at that level in place, keeping the view", async () => {
    const p = await provider();
    const opened = await openFile(p, "gfs.grib2", fs.readFileSync(GFS));
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first map");
      let from = panel.sent.length;
      await panel.drive([{ id: "picker-colormap", value: "turbo" }, { id: "picker-projection", value: "robinson" }]);
      await panel.waitSent(isType("gridReady"), from, "the map in its new view");
      const html = panel.html();
      from = panel.sent.length;
      const asked = panel.received.length;
      // From the keyboard, as Tab reaches the slider (#1059).
      await panel.drive([{ selector: `#group-dims input[data-gdim="0"]`, focus: true }]);
      let state = await slide(panel, 0, 2);
      const drawn = await panel.waitSent(drawnOrRefused, from, "500 hPa drawn");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      assert.strictEqual(drawn.messageIndex, 2, "message 2 is TMP 500 hPa");
      const request = panel.received.slice(asked).find(isType("rerenderRequest"));
      assert.ok(request, "the step asks for the message as a pick does");
      assert.strictEqual(request.message, 2);
      assert.strictEqual(request.projection, "robinson", "the projection is kept");
      assert.strictEqual(request.colormap, "turbo", "and the colormap");
      assert.strictEqual(panel.html(), html, "drawn in place: the page is not written again");
      state = await panel.drive([]);
      assert.match(state.title, /^Message 2 /, "the heading names the message drawn");
      assert.deepStrictEqual(state.inventory?.rows.map((r) => r.current)[0], true, "the group's row stays marked");
      const slider = state.groupSteppers!.sliders[0];
      assert.deepStrictEqual([slider.value, slider.text, slider.valueText, slider.place], [2, "500 hPa", "500 hPa", "(3 of 4)"]);
      assert.strictEqual(slider.focused, true, "the slider keeps the keyboard's focus through the redraw");
      // The saved view names the message and its group, at the slider's place.
      const saved = (await panel.saved()) as { selection?: { index?: number; group?: { id: string; at: Record<string, number> } } };
      assert.strictEqual(saved.selection?.index, 2);
      const groups = loadNative()!.open(fs.readFileSync(GFS)).messageGroups();
      assert.deepStrictEqual(saved.selection?.group, { id: groups[0].id, at: { level: 2 } });
    } finally {
      await opened.close();
    }
  });

  test("a step the group has no message for is shown as missing, and draws nothing new", async () => {
    const p = await provider();
    const groups = loadNative()!.open(fs.readFileSync(GFS)).messageGroups();
    const rh = groups.findIndex((g) => g.label.startsWith("Relative humidity"));
    const g = groups[rh];
    const opened = await openFile(p, "gfs.grib2", fs.readFileSync(GFS));
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first map");
      let from = panel.sent.length;
      await panel.drive([{ selector: `#inventory button.inv-draw[data-group="${rh}"]`, click: true }]);
      const drawn = await panel.waitSent(drawnOrRefused, from, "the humidity group drawn");
      assert.strictEqual(drawn.messageIndex, g.cells[0].message);
      let state = await panel.drive([]);
      const names = state.groupSteppers!.sliders.map((s) => s.name);
      assert.deepStrictEqual(names, ["Run", "Forecast", "Level"]);
      // The forecast says its valid time, which depends on the run.
      const forecast = state.groupSteppers!.sliders[1];
      const at = g.cells[0].at;
      const valid = g.cells[0].validTime!;
      assert.strictEqual(
        forecast.text,
        `${g.dimensions[1].values[at[1]].label} · ${valid.slice(0, 10)} ${valid.slice(11, 16)} UTC`,
      );
      // A position no message fills, with the others where they are: from
      // a cell of the group, along one of its dimensions.
      const has = (a: number[]) => g.cells.some((c) => c.at.every((v, i) => v === a[i]));
      let gap: { at: number[]; dim: number; pos: number } | undefined;
      for (const c of g.cells) {
        for (let d = 0; d < c.at.length && !gap; d++) {
          for (let pos = 0; pos < g.dimensions[d].values.length && !gap; pos++) {
            const there = c.at.map((v, i) => (i === d ? pos : v));
            if (!has(there)) gap = { at: c.at, dim: d, pos };
          }
        }
        if (gap) break;
      }
      assert.ok(gap, "the fixture's humidity cube is sparse");
      // To the cell the gap is beside, one slider at a time, waiting for
      // each message stepped onto.
      const cur = at.slice();
      let drawnNow = g.cells[0].message;
      for (let d = 0; d < gap.at.length; d++) {
        if (cur[d] === gap.at[d]) continue;
        cur[d] = gap.at[d];
        const before = panel.sent.length;
        await slide(panel, d, gap.at[d]);
        const cell = g.cells.find((c) => c.at.every((v, i) => v === cur[i]));
        if (cell && cell.message !== drawnNow) {
          await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === cell.message, before, `message ${cell.message} drawn`);
          drawnNow = cell.message;
        }
      }
      state = await panel.drive([]);
      assert.strictEqual(
        state.groupSteppers!.sliders[gap.dim].marks[gap.pos],
        "gone",
        "the slider marks the gap before it is stepped onto",
      );
      from = panel.sent.length;
      const asked = panel.received.length;
      state = await slide(panel, gap.dim, gap.pos);
      const level = state.groupSteppers!.sliders[gap.dim];
      assert.strictEqual(level.missing, true);
      assert.strictEqual(level.text, `${g.dimensions[gap.dim].values[gap.pos].label} · missing`);
      assert.strictEqual(level.valueText, level.text, "a screen reader hears it is missing");
      assert.match(state.groupSteppers!.note, /no message here/);
      await panel.pageTimer(500);
      assert.strictEqual(panel.received.slice(asked).filter(isType("rerenderRequest")).length, 0, "nothing is asked for");
      assert.strictEqual(panel.sent.slice(from).filter(isType("gridReady")).length, 0);
    } finally {
      await opened.close();
    }
  });

  test("an ensemble GRIB1 file's member slider steps through its members", async () => {
    const p = await provider();
    const groups = loadNative()!.open(fs.readFileSync(NCEP_MEMBERS)).messageGroups();
    const ens = groups.findIndex((g) => g.dimensions.some((d) => d.kind === "member"));
    assert.ok(ens >= 0, "the fixture has a group with members");
    const g = groups[ens];
    const opened = await openFile(p, "members.grib1", fs.readFileSync(NCEP_MEMBERS));
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first map");
      let from = panel.sent.length;
      await panel.drive([{ selector: `#inventory button.inv-draw[data-group="${ens}"]`, click: true }]);
      let drawn = await panel.waitSent(drawnOrRefused, from, "the ensemble group drawn");
      assert.strictEqual(drawn.messageIndex, g.cells[0].message);
      let state = await panel.drive([]);
      const row = state.inventory!.rows[ens];
      assert.match(row.meta, /2 members/);
      assert.deepStrictEqual(
        state.groupSteppers!.sliders.map((s) => [s.name, s.text]),
        [["Member", g.dimensions[0].values[0].label]],
      );
      for (let pos = 1; pos < g.dimensions[0].values.length; pos++) {
        from = panel.sent.length;
        await slide(panel, 0, pos);
        drawn = await panel.waitSent(drawnOrRefused, from, `member ${pos} drawn`);
        assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
        assert.strictEqual(drawn.messageIndex, g.cells.find((c) => c.at[0] === pos)!.message);
        state = await panel.drive([]);
        assert.strictEqual(state.groupSteppers!.sliders[0].text, g.dimensions[0].values[pos].label);
      }
      assert.match(g.dimensions[0].values[1].label, /member 5/);
    } finally {
      await opened.close();
    }
  });

  test("a picked u and v pair steps with the level slider", async () => {
    const p = await provider();
    const gfs = gribMessages(fs.readFileSync(GFS));
    // TMP at 80 and 100 m, and the GFS 10 m wind moved to 80 and 100 m: three
    // groups on one grid, each with the same two levels.
    const bytes = Buffer.concat([gfs[5], gfs[6], atHeight(gfs[8], 80), atHeight(gfs[8], 100), atHeight(gfs[9], 80), atHeight(gfs[9], 100)]);
    const groups = loadNative()!.open(bytes).messageGroups();
    assert.deepStrictEqual(groups.map((g) => g.cells.map((c) => c.message)), [[0, 1], [2, 3], [4, 5]], "three groups of two levels");
    const opened = await openFile(p, "winds.grib2", bytes);
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "TMP 80 m drawn");
      // The user's own pair, U and V at 80 m.
      await panel.drive([{ id: "overlay-vectors", checked: true }, { id: "vector-field-u", value: "2" }, { id: "vector-field-v", value: "4" }]);
      await waitUntil(() => panel.received.find(isType("vectorRequest")), "the arrows asked for");
      const from = panel.sent.length;
      const asked = panel.received.length;
      await slide(panel, 0, 1);
      await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 1, from, "TMP 100 m drawn");
      const controls = await panel.controls();
      assert.deepStrictEqual([controls["vector-field-u"], controls["vector-field-v"]], ["3", "5"], "U and V at 100 m");
      const request = await waitUntil(
        () => panel.received.slice(asked).filter(isType("vectorRequest")).find((r) => r.messageIndexU === 3),
        "the arrows asked for at 100 m",
      );
      assert.strictEqual(request.messageIndexV, 5);
    } finally {
      await opened.close();
    }
  });

  test("a click on the list before the first field is drawn cancels it and draws the row clicked", async () => {
    const p = await provider();
    const renders = watchRenders(p, true);
    const opened = await openFile(p, "gfs.grib2", fs.readFileSync(GFS));
    const { panel } = opened;
    try {
      // The first field is on its way, held, when the click comes.
      await waitUntil(() => (renders.drawn.length === 1 ? true : undefined), "the first field's decode to start");
      await panel.drive([{ selector: `#inventory button.inv-draw[data-message-index="4"]`, click: true }]);
      await waitUntil(() => panel.received.find((m) => isType("rerenderRequest")(m) && m.message === 4), "the click's request");
      renders.release();
      const drawn = await panel.waitSent((m) => isType("gridReady")(m), 0, "a map drawn");
      assert.strictEqual(drawn.messageIndex, 4, "the row clicked is drawn, not the first field");
      await panel.pageTimer(500);
      assert.deepStrictEqual(panel.sent.filter(isType("gridReady")).map((m) => m.messageIndex), [4], "the first field is never drawn");
      const state = await panel.drive([]);
      assert.match(state.title, /^Message 4 /, "the heading names the row clicked");
      assert.strictEqual(state.inventory!.rows.find((r) => r.current)?.name, "#4 TMP");
    } finally {
      renders.restore();
      await opened.close();
    }
  });

  test("a view saved by message index, before groups, opens on the same field", async () => {
    const p = await provider();
    const bytes = fs.readFileSync(GFS);
    let opened = await openFile(p, "gfs.grib2", bytes);
    let saved: { selection?: Record<string, unknown> };
    try {
      await opened.panel.waitSent(isType("gridReady"), 0, "the first map");
      const from = opened.panel.sent.length;
      // A message in the middle of the humidity cube, by its own row's
      // group and then its slider: message 25.
      const groups = loadNative()!.open(bytes).messageGroups();
      const rh = groups.findIndex((g) => g.cells.some((c) => c.message === 25));
      await opened.panel.drive([{ selector: `#inventory button.inv-draw[data-group="${rh}"]`, click: true }]);
      await opened.panel.waitSent(isType("gridReady"), from, "the group drawn");
      const at = groups[rh].cells.find((c) => c.message === 25)!.at;
      for (let d = 0; d < at.length; d++) await slide(opened.panel, d, at[d]);
      await opened.panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 25, from, "message 25 drawn");
      saved = (await opened.panel.saved()) as typeof saved;
      assert.ok(saved.selection?.group, "a view of this build names the group");
    } finally {
      await opened.close();
    }
    // As a view saved before groups: the message by its index and identity.
    const old = { ...saved, selection: { ...saved.selection } };
    delete old.selection.group;
    opened = await openFile(p, "gfs.grib2", bytes, old);
    try {
      const first = await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
      assert.strictEqual(first.messageIndex, 25, "the message the view names, not the first field");
      await opened.panel.pageTimer(300);
      assert.deepStrictEqual(opened.panel.sent.filter(isType("gridReady")).map((m) => m.messageIndex), [25], "and only it");
      const state = await opened.panel.drive([]);
      const g = loadNative()!.open(bytes).messageGroups().find((x) => x.cells.some((c) => c.message === 25))!;
      const at = g.cells.find((c) => c.message === 25)!.at;
      assert.deepStrictEqual(state.groupSteppers!.sliders.map((x) => x.value), at, "the sliders at its place");
    } finally {
      await opened.close();
    }
  });

  test("Render Variable… lists the groups, and draws one", async () => {
    const p = await provider();
    const opened = await openFile(p, "gfs.grib2", fs.readFileSync(GFS));
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first map");
      const groups = loadNative()!.open(fs.readFileSync(GFS)).messageGroups();
      const rh = groups.find((g) => g.label.startsWith("Relative humidity"))!;
      const from = panel.sent.length;
      const { result, offered } = await pickingWith(
        (items) => items.find((i) => i.label.startsWith("Relative humidity")),
        () => vscode.commands.executeCommand<boolean>("fieldglass.renderVariable"),
      );
      assert.strictEqual(result, true);
      assert.strictEqual(offered[0].length, 13, "one choice per group");
      assert.strictEqual(offered[0][0].label, "Temperature · Isobaric surface (hPa)");
      const drawn = await panel.waitSent(isType("gridReady"), from, "the group drawn");
      assert.strictEqual(drawn.messageIndex, rh.cells[0].message, "at its first cell");
    } finally {
      await opened.close();
    }
  });

  test("a NetCDF file of only coordinates opens its map page, its Variable picker saying no variable can be drawn", async () => {
    const p = await provider();
    const bytes = classicNetcdf(
      [["lat", 3], ["lon", 4]],
      [
        { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-10, 0, 10] },
        { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 90, 180, 270] },
      ],
    );
    const opened = await openFile(p, "coords.nc", bytes);
    const { panel } = opened;
    try {
      const first = await panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridError");
      assert.strictEqual(first.error, NOTHING_DRAWABLE);
      const state = await panel.drive([]);
      assert.strictEqual(state.sliceVariable, NO_VARIABLE_ENTRY, "the picker's one entry says why");
      assert.deepStrictEqual(state.sliceVariablesDisabled, [`${NO_VARIABLE_ENTRY} | `], "its only entry, disabled");
      assert.deepStrictEqual(state.sliceVariables, [NO_VARIABLE_ENTRY]);
      const picker = state.disabledControls.find((c) => c.id === "slice-variable");
      assert.ok(picker, "the picker is disabled");
      assert.strictEqual(picker.title, NOTHING_DRAWABLE, "saying why (#1058)");
      assert.strictEqual(state.status, NOTHING_DRAWABLE, "a plain status, not an error");
      const rows = state.inventory!.rows;
      assert.deepStrictEqual(rows.map((r) => [r.name, r.button]), [["lat", null], ["lon", null]]);
      assert.ok(rows.every((r) => r.reason !== null), "each row says why it can't be drawn");
    } finally {
      await opened.close();
    }
  });
});
