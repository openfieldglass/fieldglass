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

import type { MessageGroup } from "../../native";
import { type FieldglassEditorProvider, gribInventory, groupsOf } from "../../provider";
import { NO_VARIABLE_ENTRY, NOTHING_DRAWABLE } from "../../render-panel";
import { groupStepForms } from "../../webview/render-panel/shared";
import { loadNative } from "../../native";
import {
  answerTo,
  answerToRender,
  assertExports,
  classicNetcdf,
  extensionPath,
  isType,
  marked,
  type Msg,
  openReal,
  type PageState,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

const CRATES = path.join(extensionPath(), "..", "crates");
const GFS = path.join(CRATES, "fieldglass", "tests", "fixtures", "gfs_1p00_groups.grib2");
const HRRR = path.join(CRATES, "fieldglass-grib2", "tests", "fixtures", "hrrr_complex_spd_lambert.grib2");
const NCEP_MEMBERS = path.join(CRATES, "fieldglass-grib1", "tests", "fixtures", "ensemble_member_ncep.grib1");
const ECMWF_GRIB1 = path.join(CRATES, "fieldglass-grib1", "tests", "fixtures", "j_consecutive_latlon.grib1");
const drawnOrRefused = (m: Msg) => m && (m.type === "gridReady" || m.type === "gridError");

/** The Vectors note of a pair held with no V at the step, naming the V the
 *  picker shows (#2389). Never the bare letter: the picker has one picked. */
function heldV(state: { vectorPicked: [string | null, string | null] }): string {
  const v = state.vectorPicked[1];
  assert.ok(v && v !== "V", `a V is picked: ${String(v)}`);
  return `Arrows hidden: this file has no "${v}" at this step.`;
}

/** A row's Details "Level" and "Level type". */
function levelDetails(r: { details: ReadonlyArray<readonly [string, string, ...unknown[]]> }): [string | undefined, string | undefined] {
  const d = new Map(r.details.map(([k, v]) => [k, v]));
  return [d.get("Level"), d.get("Level type")];
}

/** The ECMWF GRIB1 fixture's message at level type `kind` (PDS octet 10)
 *  with octets 11-12 `value`. */
function grib1Level(kind: number, value: number): Buffer {
  const msg = Buffer.from(fs.readFileSync(ECMWF_GRIB1));
  msg[8 + 9] = kind;
  msg.writeUInt16BE(value, 8 + 10);
  return msg;
}

/** The offset of a GRIB2 message's section `number`. */
function section(msg: Buffer, number: number): number {
  let at = 16;
  while (msg.toString("ascii", at, at + 4) !== "7777") {
    if (msg[at + 4] === number) return at;
    at += msg.readUInt32BE(at);
  }
  throw new Error(`no section ${number}`);
}

/** The GFS fixture's first message on one surface of Code Table 4.5 type
 *  `kind` at `pa` (§4 octets 23-28), with no second surface (29-34). */
function onSurface(kind: number, pa: number): Buffer {
  const first = fs.readFileSync(GFS);
  const msg = Buffer.from(first.subarray(0, Number(first.readBigUInt64BE(8))));
  const s4 = section(msg, 4);
  msg[s4 + 22] = kind;
  msg[s4 + 23] = 0;
  msg.writeUInt32BE(pa, s4 + 24);
  msg[s4 + 28] = 255;
  msg[s4 + 29] = 255;
  msg.writeUInt32BE(0xffff_ffff, s4 + 30);
  return msg;
}

/** The GFS fixture's first message as soil temperature (TSOIL, discipline
 *  2, category 0, number 2, as GFS writes it) on a layer between two
 *  surfaces of Code Table 4.5 type `kind`, each `[scale factor, value]`
 *  (§4 octets 23-34). */
function onLayer(kind: number, top: [number, number], bottom: [number, number]): Buffer {
  const first = fs.readFileSync(GFS);
  const msg = Buffer.from(first.subarray(0, Number(first.readBigUInt64BE(8))));
  msg[6] = 2;
  const s4 = section(msg, 4);
  msg[s4 + 9] = 0;
  msg[s4 + 10] = 2;
  msg[s4 + 22] = kind;
  msg[s4 + 23] = top[0];
  msg.writeUInt32BE(top[1], s4 + 24);
  msg[s4 + 28] = kind;
  msg[s4 + 29] = bottom[0];
  msg.writeUInt32BE(bottom[1], s4 + 30);
  return msg;
}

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

/** A GRIB2 message moved to the layer from the ground to `top` metres above
 *  it: both surfaces type 103 (§4 octets 23-34, template 4.0), so every
 *  layer's first surface is 0, as HRRR's 0-1000 m and 0-6000 m shear are. */
function atLayer(message: Buffer, top: number): Buffer {
  const out = Buffer.from(message);
  let at = 16;
  while (at + 5 <= out.length && out.toString("latin1", at, at + 4) !== "7777") {
    if (out[at + 4] === 4) {
      out[at + 22] = 103;
      out[at + 23] = 0;
      out.writeUInt32BE(0, at + 24);
      out[at + 28] = 103;
      out[at + 29] = 0;
      out.writeUInt32BE(top, at + 30);
    }
    at += out.readUInt32BE(at);
  }
  return out;
}

/** A GRIB2 message as parameter `number` of category 0 (§4 octet 11,
 *  template 4.0): 0 is temperature, 6 dew point, 1 virtual temperature. */
function asParameter(message: Buffer, number: number): Buffer {
  const out = Buffer.from(message);
  let at = 16;
  while (at + 5 <= out.length && out.toString("latin1", at, at + 4) !== "7777") {
    if (out[at + 4] === 4) out[at + 10] = number;
    at += out.readUInt32BE(at);
  }
  return out;
}

/** Every `renderGrid` the addon runs for `p`, as the addon runs it: when it
 *  started, when it settled, how, and whether its own stop signal fired. */
function watchNativeRenders(p: FieldglassEditorProvider) {
  const offThread = p.offThread;
  const run = offThread.run;
  const calls: { message: unknown; started: number; settled?: number; aborted?: number; canceled?: boolean; stopped: () => boolean }[] = [];
  const patched = new WeakSet<object>();
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  (offThread as any).run = (...call: Parameters<typeof run>) => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const handle = call[0] as any;
    if (call[1] === "renderGrid" && !patched.has(handle)) {
      patched.add(handle);
      const native = handle.renderGridAsync;
      handle.renderGridAsync = (...args: unknown[]) => {
        const options = args[args.length - 1] as { signal?: AbortSignal };
        const entry: (typeof calls)[number] = {
          message: args[0],
          started: performance.now(),
          stopped: () => options.signal?.aborted === true,
        };
        calls.push(entry);
        options.signal?.addEventListener("abort", () => { entry.aborted = performance.now(); }, { once: true });
        const work = native.apply(handle, args) as Promise<unknown>;
        work.then(
          () => { entry.settled = performance.now(); entry.canceled = false; },
          () => { entry.settled = performance.now(); entry.canceled = true; },
        );
        return work;
      };
    }
    return run.apply(offThread, call);
  };
  return {
    calls,
    restore: () => {
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      delete (offThread as any).run;
    },
  };
}

/** Move the group's slider `dim` to `value`, as a user lets go of it. */
async function slide(panel: RealPanel, dim: number, value: number): Promise<PageState> {
  return panel.drive([{ selector: `#group-dims input[data-gdim="${dim}"]`, value }]);
}


/** Whether each group slider's value is on one line, its name's, with its
 *  place on that line too and the slider under them (owner decision on
 *  #2293 question 2, #2309; #2702). */
function sliderLineFaults(state: PageState): string[] {
  const faults: string[] = [];
  for (const s of state.groupSteppers?.sliders ?? []) {
    if (s.textLines.length !== 1) faults.push(`${s.name}: its value is drawn on ${s.textLines.length} lines: ${JSON.stringify(s.textLines)}`);
    if (Math.abs(s.textBox.top - s.nameBox.top) > 2) faults.push(`${s.name}: its value "${s.text}" is not on its name's line`);
    if (s.placeBox.top >= s.nameBox.bottom) faults.push(`${s.name}: its place "${s.place}" is under its name`);
    if (s.sliderBox.top < s.nameBox.bottom - 1) faults.push(`${s.name}: the slider is not under its name`);
  }
  return faults;
}
const linesHold = (state: PageState) => (state.groupSteppers?.sliders.length ?? 0) > 0 && sliderLineFaults(state).length === 0;
function assertSliderLines(state: PageState, what: string): void {
  assert.ok((state.groupSteppers?.sliders.length ?? 0) > 0, `${what}: the sliders are shown`);
  assert.deepStrictEqual(sliderLineFaults(state), [], what);
}

/** The page as wide as `px`, inside the body's padding. */
const pageWidth = (px: number) => ({ id: "body", width: `calc(${px}px - 3rem)` });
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
      // A group of several names what it spans; a group of one is a row in
      // the same style (owner decision on #2293 question 8, #2309): its
      // label over its short name and forecast, its message number in its
      // Details.
      assert.deepStrictEqual(
        { name: inv.rows[0].name, meta: inv.rows[0].meta, message: inv.rows[0].button?.message, group: inv.rows[0].button?.group },
        { name: "Temperature · Isobaric surface (hPa)", meta: "TMP · 4 levels · +24h", message: "0", group: "0" },
      );
      assert.deepStrictEqual(
        { name: inv.rows[1].name, meta: inv.rows[1].meta, message: inv.rows[1].button?.message, group: inv.rows[1].button?.group },
        { name: "Temperature · 2 m above ground", meta: "TMP · +24h", message: "4", group: "1" },
        "TMP at 2 m, a group of one, reads as a group row",
      );
      assert.strictEqual(inv.rows[1].name, groups[1].label, "named as its group is");
      assert.deepStrictEqual(inv.rows[1].details[0], ["Message", "#4"], "its number is the first of its Details");
      assert.ok(inv.rows.every((r) => !/^#\d/.test(r.name)), `no row is named by its number: ${inv.rows.map((r) => r.name).join(", ")}`);
      // The level reads in its group's words, never in pascals (#2309).
      assert.deepStrictEqual(new Map(inv.rows[1].details).get("Level"), "2 m above ground");
      assert.ok(!state.text.includes("Pick a field to draw it here."), "no hint line over the list (#2309)");
      assert.ok(!opened.panel.html().includes("inventory-hint"), "nor its node");
      assert.strictEqual(state.breadcrumb, "gfs.grib2 › message 0 › 1000 hPa › 2026-12-16T00:00:00Z › +24h", "the level in hPa, as the slider says it");
      // A field is drawn, so the exports are usable (#2309).
      assertExports(state, true, "drawn");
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
      const changed = marked(panel);
      await panel.drive([{ id: "picker-colormap", value: "turbo" }, { id: "picker-projection", value: "robinson" }]);
      // Each change asks for a render, and both can be answered: wait for the
      // second's, so the first's is not taken for the slider's below (#2349).
      assert.strictEqual((await answerToRender(panel, changed, "the map in its new view", 2)).type, "gridReady");
      const html = panel.html();
      const before = marked(panel);
      // From the keyboard, as Tab reaches the slider (#1059).
      await panel.drive([{ selector: `#group-dims input[data-gdim="0"]`, focus: true }]);
      let state = await slide(panel, 0, 2);
      const drawn = await answerToRender(panel, before, "500 hPa drawn");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      assert.strictEqual(drawn.messageIndex, 2, "message 2 is TMP 500 hPa");
      const request = panel.received.slice(before.received).find(isType("rerenderRequest"));
      assert.ok(request, "the step asks for the message as a pick does");
      assert.strictEqual(request.message, 2);
      assert.strictEqual(request.projection, "robinson", "the projection is kept");
      assert.strictEqual(request.colormap, "turbo", "and the colormap");
      assert.strictEqual(panel.html(), html, "drawn in place: the page is not written again");
      state = await panel.drive([]);
      assert.strictEqual(state.title, "Temperature · 500 hPa (K)", "the heading names the field drawn");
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

  test("at the drawer's narrowest beside the map, and at 1600 px, each slider's value and place stay on its name's line (#2702)", async () => {
    const p = await provider();
    const groups = loadNative()!.open(fs.readFileSync(GFS)).messageGroups();
    const rh = groups.findIndex((g) => g.label.startsWith("Relative humidity"));
    const g = groups[rh];
    const opened = await openFile(p, "gfs.grib2", fs.readFileSync(GFS));
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first map");
      const from = panel.sent.length;
      await panel.drive([{ selector: `#inventory button.inv-draw[data-group="${rh}"]`, click: true }]);
      await panel.waitSent(drawnOrRefused, from, "the humidity group drawn");
      const at = g.cells[0].at;
      const forms = g.dimensions.map((_, i) => groupStepForms(g, i, at[i], at));
      assert.ok(forms[1].length > 1, `the forecast has shorter forms: ${JSON.stringify(forms[1])}`);
      // 700 px puts the list over the map and 1000 px beside it; at both,
      // the drawer is beside the map at its 18rem minimum, where the
      // Forecast's whole value and its place did not fit beside its name.
      for (const px of [700, 1000, 1600]) {
        const state = await panel.drive([pageWidth(px)]);
        const drawer = state.layout.drawer!.box;
        const map = state.layout.renderArea!;
        assert.ok(map.right <= drawer.left && map.top < drawer.bottom && drawer.top < map.bottom, `${px} px: the drawer is beside the map`);
        if (px < 1600) assert.strictEqual(Math.round(drawer.right - drawer.left), 18 * 16, `${px} px: the drawer is at its narrowest`);
        assert.ok(state.groupSteppers!.fitted, `${px} px: the values are fitted at this width`);
        assertSliderLines(state, `${px} px`);
        const sliders = state.groupSteppers!.sliders;
        sliders.forEach((s, i) => {
          // The value is one of its forms, and a shortened one has the whole
          // text in its tooltip; a screen reader always hears it whole.
          assert.ok(forms[i].includes(s.text), `${px} px: ${s.name} reads "${s.text}", one of ${JSON.stringify(forms[i])}`);
          assert.strictEqual(s.fullText, s.text === forms[i][0] ? null : forms[i][0], `${px} px: ${s.name}'s tooltip`);
          assert.strictEqual(s.valueText, forms[i][0], `${px} px: ${s.name}'s value is read whole`);
          // Nothing is shortened that fits whole.
          if (px === 1600) assert.strictEqual(s.text, forms[i][0], `${px} px: ${s.name} is shown whole`);
        });
      }
      // A panel too narrow for even the shortest form shows the value in
      // full, wrapping at its spaces as before, rather than a part of it.
      const narrow = await panel.drive([pageWidth(200)]);
      assert.ok(narrow.groupSteppers!.fitted, "200 px: the values are fitted at this width");
      const forecast = narrow.groupSteppers!.sliders[1];
      assert.ok(forecast.placeBox.top >= forecast.nameBox.bottom, "200 px: no form of the Forecast fits beside its name");
      assert.deepStrictEqual([forecast.text, forecast.fullText], [forms[1][0], null], "200 px: the Forecast is shown in full");
      // Sliders built while put away are shown whole, and fitted when they
      // are laid out again, with no window resize to tell the page.
      await panel.drive([pageWidth(700)]);
      await panel.drive([{ id: "group-row", display: "none" }]);
      for (const group of [0, rh]) {
        const before = panel.sent.length;
        await panel.drive([{ selector: `#inventory button.inv-draw[data-group="${group}"]`, click: true }]);
        await panel.waitSent(drawnOrRefused, before, `group ${group} drawn`);
      }
      await panel.drive([{ id: "group-row", display: "" }]);
      let shown = await panel.drive([]);
      for (const until = Date.now() + 5000; !linesHold(shown) && Date.now() < until; ) {
        await new Promise((r) => setTimeout(r, 50));
        shown = await panel.drive([]);
      }
      assertSliderLines(shown, "700 px, laid out again");
    } finally {
      await opened.close();
    }
  });

  test("runs over several years keep their year at the drawer's narrowest, so no two read alike (#2702)", async () => {
    // TMP at 2 m (message 4) run monthly for ten years: one group whose
    // Run slider has 120 values, the same day and hour in every year.
    const tmp = gribMessages(fs.readFileSync(GFS))[4];
    const runs: Buffer[] = [];
    for (let year = 2017; year < 2027; year++) {
      for (let month = 1; month <= 12; month++) {
        const msg = Buffer.from(tmp);
        const s1 = section(msg, 1);
        msg.writeUInt16BE(year, s1 + 12);
        msg[s1 + 14] = month;
        runs.push(msg);
      }
    }
    const bytes = Buffer.concat(runs);
    const g = loadNative()!.open(bytes).messageGroups()[0];
    const run = g.dimensions.findIndex((d) => d.kind === "reference_time");
    assert.strictEqual(g.dimensions[run]?.values.length, 120, "one group with 120 runs");
    const opened = await openFile(await provider(), "runs.grib2", bytes);
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first map");
      await panel.drive([pageWidth(700)]);
      for (const pos of [0, 12, 99, 111, 119]) {
        const before = panel.sent.length;
        if (pos > 0) {
          await slide(panel, run, pos);
          await panel.waitSent(drawnOrRefused, before, `run ${pos} drawn`);
        }
        const state = await panel.drive([]);
        assertSliderLines(state, `run ${pos + 1} of 120`);
        const s = state.groupSteppers!.sliders[run];
        const year = g.dimensions[run].values[pos].label.slice(0, 4);
        assert.ok(s.text.startsWith(`${year}-`), `run ${pos + 1} of 120 reads "${s.text}", with its year ${year}`);
      }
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
      // The sliders are measured at a set page width, with the drawer beside
      // the map and wider than its narrowest. The window VS Code gives the
      // test differs by version: stable's put the drawer under the map, and
      // 1.85's left it beside at its 18rem minimum, where the Forecast's
      // value fits beside its name by a fraction of a pixel and a runner's
      // fonts put it under (#2682).
      await panel.drive([pageWidth(1600)]);
      let from = panel.sent.length;
      await panel.drive([{ selector: `#inventory button.inv-draw[data-group="${rh}"]`, click: true }]);
      const drawn = await panel.waitSent(drawnOrRefused, from, "the humidity group drawn");
      assert.strictEqual(drawn.messageIndex, g.cells[0].message);
      let state = await panel.drive([]);
      const names = state.groupSteppers!.sliders.map((s) => s.name);
      assert.deepStrictEqual(names, ["Run", "Forecast", "Level"]);
      // Each slider's value line ends at its position, with no separator.
      assert.deepStrictEqual(state.groupSteppers!.sliders.map((s) => s.placeAfter), ["none", "none", "none"]);
      // Compact (owner decision on #2293 question 2, #2309): each slider is
      // two lines, its name and value on the first and the slider across
      // the second, and the three take about 220 px at most.
      const block = state.groupSteppers!.box;
      assert.ok(block.bottom - block.top <= 220, `three sliders take ${block.bottom - block.top} px`);
      for (const s of state.groupSteppers!.sliders) {
        assert.ok(s.sliderBox.top >= s.nameBox.bottom - 1, `${s.name}: the slider is under its name`);
        assert.ok(Math.abs(s.textBox.top - s.nameBox.top) <= 2, `${s.name}: its value is on its name's line`);
        assert.ok(s.sliderBox.right - s.sliderBox.left >= 0.9 * (block.right - block.left), `${s.name}: the slider runs across the drawer`);
      }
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

  test("a picked pair steps between two layers that share a first surface (0-1000 m and 0-6000 m)", async () => {
    const p = await provider();
    const gfs = gribMessages(fs.readFileSync(GFS));
    const bytes = Buffer.concat([
      atLayer(gfs[5], 1000), atLayer(gfs[5], 6000),
      atLayer(gfs[8], 1000), atLayer(gfs[8], 6000),
      atLayer(gfs[9], 1000), atLayer(gfs[9], 6000),
    ]);
    const groups = loadNative()!.open(bytes).messageGroups();
    assert.deepStrictEqual(groups.map((g) => g.cells.map((c) => c.message)), [[0, 1], [2, 3], [4, 5]], "three groups of two layers");
    assert.deepStrictEqual(groups[0].dimensions[0].values.map((v) => v.number), [0, 0], "both layers read number 0");
    const opened = await openFile(p, "layers.grib2", bytes);
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "TMP 0-1000 m drawn");
      await panel.drive([{ id: "overlay-vectors", checked: true }, { id: "vector-field-u", value: "2" }, { id: "vector-field-v", value: "4" }]);
      await waitUntil(() => panel.received.find(isType("vectorRequest")), "the arrows asked for");
      const from = panel.sent.length;
      const asked = panel.received.length;
      await slide(panel, 0, 1);
      await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 1, from, "TMP 0-6000 m drawn");
      const controls = await panel.controls();
      assert.deepStrictEqual([controls["vector-field-u"], controls["vector-field-v"]], ["3", "5"], "U and V at 0-6000 m");
      const request = await waitUntil(
        () => panel.received.slice(asked).filter(isType("vectorRequest")).find((r) => r.messageIndexU === 3),
        "the arrows asked for at 0-6000 m",
      );
      assert.strictEqual(request.messageIndexV, 5);
    } finally {
      await opened.close();
    }
  });

  test("a picked pair with no V at the step stepped to hides its arrows and says so, and comes back where it has one", async () => {
    const p = await provider();
    const gfs = gribMessages(fs.readFileSync(GFS));
    // TMP and U at 80 and 100 m, V at 80 m only.
    const bytes = Buffer.concat([gfs[5], gfs[6], atHeight(gfs[8], 80), atHeight(gfs[8], 100), atHeight(gfs[9], 80)]);
    const opened = await openFile(p, "winds.grib2", bytes);
    const { panel } = opened;
    let saved: unknown;
    try {
      await panel.waitSent(isType("gridReady"), 0, "TMP 80 m drawn");
      const ticked = marked(panel);
      await panel.drive([{ id: "overlay-vectors", checked: true }, { id: "vector-field-u", value: "2" }, { id: "vector-field-v", value: "4" }]);
      // Each control asks again: take the last's answer, not the first (#2353).
      const arrows = await answerTo("vector", panel, ticked, "the arrows drawn");
      // All three requests name one pair, so only `seq` tells the answers apart.
      assert.deepStrictEqual([arrows.pair, arrows.seq], [[2, 4], panel.received.filter(isType("vectorRequest")).pop().seq]);
      let from = panel.sent.length;
      let asked = panel.received.length;
      await slide(panel, 0, 1);
      await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 1, from, "TMP 100 m drawn");
      let state = await panel.drive([]);
      for (let i = 0; i < 50 && state.vectorStatus === ""; i++) {
        await panel.pageTimer(100);
        state = await panel.drive([]);
      }
      assert.strictEqual(state.vectorStatus, heldV(state), "the note names the V picked (#2389)");
      const controls = await panel.controls();
      assert.deepStrictEqual([controls["vector-field-u"], controls["vector-field-v"]], ["2", "4"], "the pair is held, not swapped for another");
      await panel.pageTimer(300);
      assert.deepStrictEqual(panel.received.slice(asked).filter(isType("vectorRequest")), [], "no arrows asked for at 100 m");
      // Back at 80 m the pair has its messages again.
      from = panel.sent.length;
      asked = panel.received.length;
      await slide(panel, 0, 0);
      await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 0, from, "TMP 80 m drawn again");
      const again = await waitUntil(
        () => panel.received.slice(asked).filter(isType("vectorRequest")).find((r) => r.messageIndexU === 2),
        "the arrows asked for at 80 m",
      );
      assert.strictEqual(again.messageIndexV, 4);
      const back = await panel.drive([]);
      assert.strictEqual(back.vectorStatus, "");
      // Held again at 100 m, then the window reloads: the pair is held as it
      // was, and no arrows of 80 m are drawn over the map at 100 m.
      from = panel.sent.length;
      await slide(panel, 0, 1);
      await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 1, from, "TMP 100 m drawn again");
      await panel.pageTimer(300);
      saved = await panel.saved();
    } finally {
      await opened.close();
    }
    const reopened = await openFile(p, "winds.grib2", bytes, saved);
    try {
      await reopened.panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 1, 0, "TMP 100 m drawn after the reload");
      let after = await reopened.panel.drive([]);
      for (let i = 0; i < 50 && after.vectorStatus === ""; i++) {
        await reopened.panel.pageTimer(100);
        after = await reopened.panel.drive([]);
      }
      assert.strictEqual(after.vectorStatus, heldV(after), "the row says so again");
      const reloaded = await reopened.panel.controls();
      assert.deepStrictEqual([reloaded["vector-field-u"], reloaded["vector-field-v"]], ["2", "4"], "the pair, held");
      await reopened.panel.pageTimer(300);
      assert.deepStrictEqual(reopened.panel.received.filter(isType("vectorRequest")), [], "no arrows asked for after the reload");
    } finally {
      await reopened.close();
    }
  });

  test("a pair held at the step an editor opens on stays held after a reload", async () => {
    const p = await provider();
    const gfs = gribMessages(fs.readFileSync(GFS));
    // TMP and U at 80 and 100 m, V at 100 m only. The editor opens on TMP
    // 80 m, so a reload draws it with no step that could hold the pair.
    const bytes = Buffer.concat([gfs[5], gfs[6], atHeight(gfs[8], 80), atHeight(gfs[8], 100), atHeight(gfs[9], 100)]);
    const opened = await openFile(p, "winds.grib2", bytes);
    const { panel } = opened;
    let saved: unknown;
    try {
      await panel.waitSent(isType("gridReady"), 0, "TMP 80 m drawn");
      let from = panel.sent.length;
      await slide(panel, 0, 1);
      await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 1, from, "TMP 100 m drawn");
      const ticked = marked(panel);
      await panel.drive([{ id: "overlay-vectors", checked: true }, { id: "vector-field-u", value: "3" }, { id: "vector-field-v", value: "4" }]);
      const arrows = await answerTo("vector", panel, ticked, "the arrows at 100 m drawn");
      // All three requests name one pair, so only `seq` tells the answers apart.
      assert.deepStrictEqual([arrows.pair, arrows.seq], [[3, 4], panel.received.filter(isType("vectorRequest")).pop().seq]);
      from = panel.sent.length;
      await slide(panel, 0, 0);
      await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 0, from, "TMP 80 m drawn");
      await panel.pageTimer(300);
      const held = await panel.drive([]);
      assert.strictEqual(held.vectorStatus, heldV(held));
      saved = await panel.saved();
    } finally {
      await opened.close();
    }
    const reopened = await openFile(p, "winds.grib2", bytes, saved);
    try {
      await reopened.panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 0, 0, "TMP 80 m drawn after the reload");
      await reopened.panel.pageTimer(500);
      const after = await reopened.panel.drive([]);
      assert.strictEqual(after.vectorStatus, heldV(after), "the row says so again");
      const reloaded = await reopened.panel.controls();
      assert.deepStrictEqual([reloaded["vector-field-u"], reloaded["vector-field-v"]], ["3", "4"], "the pair, held");
      assert.deepStrictEqual(reopened.panel.received.filter(isType("vectorRequest")), [], "no arrows of 100 m over the map at 80 m");
    } finally {
      await reopened.close();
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
      assert.strictEqual(state.title, "Temperature · 2 m above ground (K)", "the heading names the row clicked");
      assert.strictEqual(state.inventory!.rows.find((r) => r.current)?.name, "Temperature · 2 m above ground");
    } finally {
      renders.restore();
      await opened.close();
    }
  });

  test("a click on another field while the addon decodes the first stops that decode (HRRR, 1.9 million points)", async () => {
    const p = await provider();
    const hrrr = gribMessages(fs.readFileSync(HRRR))[0];
    const bytes = Buffer.concat([hrrr, asParameter(hrrr, 6), asParameter(hrrr, 1)]);
    const renders = watchNativeRenders(p);
    const opened = await openFile(p, "hrrr.grib2", bytes);
    const { panel } = opened;
    try {
      await waitUntil(() => renders.calls[0], "the first field's decode to start in the addon");
      const clicked = performance.now();
      await panel.drive([{ selector: `#inventory button.inv-draw[data-message-index="1"]`, click: true }]);
      const drawn = await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 1, 0, "the field clicked");
      const clickToDraw = performance.now() - clicked;
      const first = renders.calls[0];
      await waitUntil(() => (first.settled !== undefined ? true : undefined), "the first decode to settle");
      const stopped = first.stopped();
      // The field clicked did not wait for the first decode to stop, which
      // only shows where that decode took a while to stop.
      const waited = renders.calls[1] !== undefined && first.aborted !== undefined &&
        first.settled! - first.aborted > 20 && renders.calls[1].started >= first.settled!;
      const canceled = first.canceled;
      const shown = panel.sent.filter(isType("gridReady")).map((m) => m.messageIndex);
      // Steady: a click on a third field once nothing else runs.
      await panel.pageTimer(300);
      const again = performance.now();
      const from = panel.sent.length;
      await panel.drive([{ selector: `#inventory button.inv-draw[data-message-index="2"]`, click: true }]);
      await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 2, from, "the third field");
      const steady = performance.now() - again;
      // Measured for the PR body.
      console.log(`[#2293] HRRR click-to-draw: ${clickToDraw.toFixed(0)} ms during the opening decode, ${steady.toFixed(0)} ms steady`);
      assert.strictEqual(drawn.messageIndex, 1);
      assert.ok(stopped, "the first field's decode was stopped, not left to run");
      assert.strictEqual(canceled, true, "and ended canceled");
      assert.ok(!waited, "the field clicked started without waiting for the first decode to stop");
      assert.deepStrictEqual(shown, [1], "the first field is never drawn");
    } finally {
      renders.restore();
      await opened.close();
    }
  });

  test("a click on the row being drawn on open lets that draw finish, and draws it once", async () => {
    const p = await provider();
    const hrrr = gribMessages(fs.readFileSync(HRRR))[0];
    const bytes = Buffer.concat([hrrr, asParameter(hrrr, 6)]);
    const renders = watchNativeRenders(p);
    const opened = await openFile(p, "hrrr.grib2", bytes);
    const { panel } = opened;
    try {
      await waitUntil(() => renders.calls[0], "the first field's decode to start in the addon");
      await panel.drive([{ selector: `#inventory button.inv-draw[data-message-index="0"]`, click: true }]);
      await waitUntil(() => panel.received.find((m) => isType("rerenderRequest")(m) && m.message === 0), "the click's request");
      await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === 0, 0, "the first field");
      const first = renders.calls[0];
      await waitUntil(() => (first.settled !== undefined ? true : undefined), "the first decode to settle");
      assert.ok(!first.stopped(), "the first field's decode was not stopped");
      assert.strictEqual(first.canceled, false, "it ran to its end");
      await panel.pageTimer(300);
      assert.deepStrictEqual(panel.sent.filter(isType("gridReady")).map((m) => m.messageIndex), [0], "drawn once");
      const state = await panel.drive([]);
      assert.strictEqual(
        state.inventory!.rows.find((r) => r.current)?.name,
        loadNative()!.open(bytes).messageGroups().find((g) => g.cells.some((c) => c.message === 0))?.label,
        "the row clicked is the current one",
      );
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
    // The same view on the file without that message: nothing is drawn, and
    // no sliders stand under "No message drawn".
    const without = Buffer.concat(gribMessages(bytes).filter((_, i) => i !== 25));
    opened = await openFile(p, "gfs.grib2", without, saved);
    try {
      const first = await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridError", "the view's message is gone, so nothing is drawn");
      await opened.panel.pageTimer(300);
      const state = await opened.panel.drive([]);
      assert.match(state.title, /^No message drawn/);
      assert.strictEqual(state.groupSteppers?.shown, false, "no sliders while no message is drawn");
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

  test("a Zarr store of only coordinates opens its map page, its Variable picker saying no variable can be drawn", async () => {
    const root = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2293-")), "coords.zarr");
    fs.mkdirSync(root);
    fs.writeFileSync(path.join(root, ".zgroup"), JSON.stringify({ zarr_format: 2 }));
    const array = (name: string, values: number[], units: string) => {
      const dir = path.join(root, name);
      fs.mkdirSync(dir);
      fs.writeFileSync(
        path.join(dir, ".zarray"),
        JSON.stringify({ zarr_format: 2, shape: [values.length], chunks: [values.length], dtype: "<f8", compressor: null, fill_value: null, order: "C", filters: null }),
      );
      fs.writeFileSync(path.join(dir, ".zattrs"), JSON.stringify({ _ARRAY_DIMENSIONS: [name], units }));
      const bytes = Buffer.alloc(values.length * 8);
      values.forEach((v, i) => bytes.writeDoubleLE(v, i * 8));
      fs.writeFileSync(path.join(dir, "0"), bytes);
    };
    array("lat", [-10, 0, 10], "degrees_north");
    array("lon", [0, 90, 180, 270], "degrees_east");
    const p = await provider();
    const panel = await openReal(p, () => p.openZarrStore(vscode.Uri.file(root)));
    try {
      const first = await panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridError");
      assert.strictEqual(first.error, NOTHING_DRAWABLE);
      const state = await panel.drive([]);
      assert.deepStrictEqual(state.sliceVariables, [NO_VARIABLE_ENTRY]);
      assert.deepStrictEqual(state.sliceVariablesDisabled, [`${NO_VARIABLE_ENTRY} | `], "its only entry, disabled");
      assert.strictEqual(state.disabledControls.find((c) => c.id === "slice-variable")?.title, NOTHING_DRAWABLE);
      assert.deepStrictEqual(state.inventory!.rows.map((r) => [r.name, r.button]), [["lat", null], ["lon", null]]);
    } finally {
      panel.dispose();
      fs.rmSync(path.dirname(root), { recursive: true, force: true });
    }
  });

  test("a Zarr store of only coordinates and 2-D latitude and longitude planes opens its map page (#2389)", async () => {
    const root = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2389-")), "planes.zarr");
    fs.mkdirSync(root);
    fs.writeFileSync(path.join(root, ".zgroup"), JSON.stringify({ zarr_format: 2 }));
    const array = (name: string, shape: number[], dims: string[], attrs: Record<string, string>) => {
      const dir = path.join(root, name);
      fs.mkdirSync(dir);
      fs.writeFileSync(
        path.join(dir, ".zarray"),
        JSON.stringify({ zarr_format: 2, shape, chunks: shape, dtype: "<f4", compressor: null, fill_value: null, order: "C", filters: null }),
      );
      fs.writeFileSync(path.join(dir, ".zattrs"), JSON.stringify({ _ARRAY_DIMENSIONS: dims, ...attrs }));
      fs.writeFileSync(path.join(dir, shape.map(() => "0").join(".")), Buffer.alloc(shape.reduce((a, b) => a * b, 4)));
    };
    // The latitude plane names itself and the longitude plane as its pair,
    // so both are planes of a grid, and nothing else in the store is a field.
    array("lat", [2, 3], ["y", "x"], { units: "degrees_north", standard_name: "latitude", coordinates: "lat lon" });
    array("lon", [2, 3], ["y", "x"], { units: "degrees_east", standard_name: "longitude" });
    array("y", [2], ["y"], {});
    array("x", [3], ["x"], {});
    const native = loadNative();
    assert.ok(native, "native binding required");
    const handle = native.openStore(root);
    const codes = handle.undrawable().map((u) => u.cause.code).sort();
    handle.close();
    assert.deepStrictEqual(codes, ["coordinate", "coordinate", "grid_coordinate", "grid_coordinate"], "the case this needs");
    const p = await provider();
    const panel = await openReal(p, () => p.openZarrStore(vscode.Uri.file(root)));
    try {
      const first = await panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridError");
      assert.strictEqual(first.error, NOTHING_DRAWABLE, "its map page, saying nothing can be drawn");
      const state = await panel.drive([]);
      assert.deepStrictEqual(state.sliceVariables, [NO_VARIABLE_ENTRY]);
      const rows = state.inventory!.rows;
      assert.ok(rows.every((r) => r.button === null && r.notDrawn?.text === "Not drawn"), JSON.stringify(rows));
      assert.strictEqual(rows.find((r) => r.name === "lon")?.reason, 'The longitudes of the "lat" grid.');
    } finally {
      panel.dispose();
      fs.rmSync(path.dirname(root), { recursive: true, force: true });
    }
  });

  test("a Zarr array whose .zarray is not JSON names the file in its row (#2389)", async () => {
    const root = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2389-")), "broken.zarr");
    fs.mkdirSync(path.join(root, "tas"), { recursive: true });
    fs.mkdirSync(path.join(root, "broken"));
    fs.writeFileSync(path.join(root, ".zgroup"), JSON.stringify({ zarr_format: 2 }));
    fs.writeFileSync(
      path.join(root, "tas", ".zarray"),
      JSON.stringify({ zarr_format: 2, shape: [2, 3], chunks: [2, 3], dtype: "<f4", compressor: null, fill_value: null, order: "C", filters: null }),
    );
    fs.writeFileSync(path.join(root, "tas", ".zattrs"), JSON.stringify({ _ARRAY_DIMENSIONS: ["y", "x"] }));
    fs.writeFileSync(path.join(root, "tas", "0.0"), Buffer.alloc(24));
    fs.writeFileSync(path.join(root, "broken", ".zarray"), '{"zarr_format": 2, "shape": ');
    const p = await provider();
    const panel = await openReal(p, () => p.openZarrStore(vscode.Uri.file(root)));
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      const rows = (await panel.drive([])).inventory!.rows;
      const broken = rows.find((r) => r.name === "broken");
      assert.ok(broken, JSON.stringify(rows.map((r) => r.name)));
      assert.strictEqual(broken.reason, "Fieldglass couldn't read its metadata (.zarray).");
      assert.strictEqual(broken.notDrawn?.text, "Not drawn");
    } finally {
      panel.dispose();
      fs.rmSync(path.dirname(root), { recursive: true, force: true });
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
      assert.ok(rows.every((r) => r.notDrawn?.text === "Not drawn" && r.notDrawn.shown), "and is marked, visibly (#2389)");
      // Nothing is drawn, so the exports and views are disabled, saying why,
      // and stay on the page (owner decision on #2293 question 5, #2309).
      assertExports(state, false, "nothing drawable");
      assert.ok(!state.text.includes("Pick a field to draw it here."), "no hint line over the list (#2309)");
    } finally {
      await opened.close();
    }
  });

  test("two wind groups on one grid in two frames are listed as grid-relative and earth-relative winds (#2309)", async () => {
    const p = await provider();
    const bytes = fs.readFileSync(path.join(CRATES, "fieldglass", "tests", "fixtures", "uv_frames.grib2"));
    const opened = await openFile(p, "uv_frames.grib2", bytes);
    try {
      await opened.panel.waitSent(drawnOrRefused, 0, "the first answer");
      const rows = (await opened.panel.drive([])).inventory!.rows;
      // Each is a group of one, which the list names by its group's label
      // (#2309), so the frame tells the two V rows apart.
      assert.deepStrictEqual(rows.map((r) => [r.name, r.meta]), [
        ["U-component of wind · Mean sea level", "UGRD · +24h"],
        ["V-component of wind · Mean sea level · grid-relative winds", "VGRD · +24h"],
        ["V-component of wind · Mean sea level · earth-relative winds", "VGRD · +24h"],
        ["Temperature · 2 m above ground", "TMP · +0h"],
      ]);
    } finally {
      await opened.close();
    }
  });

  test("a GFS soil layer reads compactly in its slider, heading and line under it, and a PV surface in its row (#2427)", async () => {
    const p = await provider();
    // GFS's four soil layers, 0-0.1, 0.1-0.4, 0.4-1 and 1-2 m, then
    // temperature on the 2 PVU surface, which GFS writes as 2000 at scale
    // factor 9, a group of one.
    const pv = onSurface(109, 2_000);
    pv[section(pv, 4) + 23] = 9;
    const bytes = Buffer.concat([
      onLayer(106, [0, 0], [1, 1]),
      onLayer(106, [1, 1], [1, 4]),
      onLayer(106, [1, 4], [0, 1]),
      onLayer(106, [0, 1], [0, 2]),
      pv,
    ]);
    const opened = await openFile(p, "gfs_soil.grib2", bytes);
    const { panel } = opened;
    try {
      const first = await panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
      assert.strictEqual(first.messageIndex, 0, "the top layer first");
      let state = await panel.drive([]);
      const rows = state.inventory!.rows;
      assert.deepStrictEqual(
        rows.map((r) => [r.name, r.meta]),
        [
          ["Soil temperature · Depth below land surface (m)", "TSOIL · 4 levels · +24h"],
          ["Temperature · 2 PVU", "TMP · +24h"],
        ],
      );
      assert.strictEqual(state.title, "Soil temperature · 0–0.1 m below ground (K)");
      assert.ok(state.breadcrumb.includes(" › 0–0.1 m below ground › "), state.breadcrumb);
      assert.deepStrictEqual(
        state.groupSteppers!.sliders.map(({ name, text, place }) => ({ name, text, place })),
        [{ name: "Level", text: "0–0.1 m below ground", place: "(1 of 4)" }],
      );
      const from = panel.sent.length;
      state = await slide(panel, 0, 3);
      const drawn = await panel.waitSent(drawnOrRefused, from, "1-2 m drawn");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      assert.strictEqual(drawn.messageIndex, 3);
      state = await panel.drive([]);
      assert.strictEqual(state.title, "Soil temperature · 1–2 m below ground (K)");
      assert.strictEqual(state.groupSteppers!.sliders[0].text, "1–2 m below ground");
      assert.ok(!/Depth below land surface \(m\) to/.test(state.text), "no layer names its type twice");
    } finally {
      await opened.close();
    }
  });

  test("a group of potential vorticity surfaces reads in PVU in its row, slider, heading and numbers (#2427)", async () => {
    const p = await provider();
    // 2, 1.5 and -2 PVU, as GFS writes them: 2000 at scale factor 9, 15 at
    // 7, and -2000 (sign bit set) at 9.
    const pv = (scale: number, value: number): Buffer => {
      const msg = onSurface(109, value);
      msg[section(msg, 4) + 23] = scale;
      return msg;
    };
    const bytes = Buffer.concat([pv(9, 2_000), pv(7, 15), pv(9, 0x8000_07d0)]);
    const groups = loadNative()!.open(bytes).messageGroups();
    assert.strictEqual(groups.length, 1, "one group of three surfaces");
    assert.strictEqual(groups[0].displayLevelType, "Potential vorticity surface (PVU)");
    const level = groups[0].dimensions.find((d) => d.kind === "level")!;
    assert.deepStrictEqual(level.values.map((v) => [v.label, v.number]), [["-2 PVU", -2], ["1.5 PVU", 1.5], ["2 PVU", 2]]);
    const opened = await openFile(p, "gfs_pv.grib2", bytes);
    const { panel } = opened;
    try {
      const first = await panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
      assert.strictEqual(first.messageIndex, 2, "the lowest value first: -2 PVU");
      const state = await panel.drive([]);
      const row = state.inventory!.rows[0];
      assert.deepStrictEqual([row.name, row.meta], ["Temperature · Potential vorticity surface (PVU)", "TMP · 3 levels · +24h"]);
      assert.strictEqual(state.title, "Temperature · -2 PVU (K)");
      assert.deepStrictEqual(
        state.groupSteppers!.sliders.map(({ name, text, place }) => ({ name, text, place })),
        [{ name: "Level", text: "-2 PVU", place: "(1 of 3)" }],
      );
      assert.ok(!/K m² kg⁻¹ s⁻¹|0\.000002/.test(state.text), "no level reads in SI units");
    } finally {
      await opened.close();
    }
  });

  test("without groups, a level stated in pascals still reads in hPa, its type with it (#2309)", () => {
    const h = loadNative()!.open(fs.readFileSync(GFS));
    const listings = [0, 18, 30].map((i) => h.messageListing(i));
    const rows = gribInventory(listings, null).sections[0].rows;
    assert.deepStrictEqual(rows.map(levelDetails), [
      ["1000", "Isobaric surface (hPa)"],
      ["1", "Isobaric surface (hPa)"],
      ["Ground or water surface", "Ground or water surface"],
    ]);
  });

  test("a parcel's departure level and a pressure difference read in hPa, as the reader shows them (#2328)", () => {
    const parcel = "Departure level of a mixed layer parcel of air with specified layer depth";
    const difference = "Level at specified pressure difference from ground";
    const messages = [onSurface(18, 18_000), onSurface(18, 9_000), onSurface(108, 3_000)];
    const h = loadNative()!.open(Buffer.concat(messages));
    const listings = messages.map((_, i) => h.messageListing(i));
    // The reader states them in pascals, and shows them in hectopascals.
    assert.deepStrictEqual(listings.map((m) => [m.level, m.displayLevel, m.displayLevelType]), [
      ["18000", "180", `${parcel} (hPa)`],
      ["9000", "90", `${parcel} (hPa)`],
      ["3000", "30", `${difference} (hPa)`],
    ]);
    // Without groups, each row's Details.
    const rows = gribInventory(listings, null).sections[0].rows;
    assert.deepStrictEqual(rows.map(levelDetails), [
      ["180", `${parcel} (hPa)`],
      ["90", `${parcel} (hPa)`],
      ["30", `${difference} (hPa)`],
    ]);
    // With them, the two departure levels are one group, whose Details name
    // the level type in hPa, as its label does.
    const grouped = gribInventory(listings, groupsOf(h, listings.length)).sections[0].rows;
    const parcels = grouped.find((r) => r.group?.messages.length === 2);
    assert.ok(parcels, grouped.map((r) => r.name).join(" | "));
    assert.strictEqual(levelDetails(parcels)[1], `${parcel} (hPa)`);
    assert.ok(!parcels.name.includes("(Pa)"), parcels.name);
  });

  test("every level the list shows is the reader's own, so the extension converts no unit (#2328)", () => {
    const native = loadNative()!;
    let converted = 0;
    for (const file of [GFS, HRRR, NCEP_MEMBERS]) {
      const h = native.open(fs.readFileSync(file));
      const listings = Array.from({ length: h.count() }, (_, i) => h.messageListing(i));
      const rows = gribInventory(listings, null).sections[0].rows;
      rows.forEach((r, i) => {
        const m = listings[i];
        assert.deepStrictEqual(levelDetails(r), [m.displayLevel ?? "—", m.displayLevelType ?? "—"], `${file} #${i}`);
        if (m.displayLevel !== m.level) converted += 1;
      });
    }
    // A corpus whose levels are all shown as stated would prove nothing.
    assert.ok(converted > 0, "at least one level is shown in another unit than it is stated in");
  });

  test("a group of one ensemble member keeps its member on the line under its name (#2309)", () => {
    const listing = { ...loadNative()!.open(fs.readFileSync(GFS)).messageListing(4), ensembleMember: 7 };
    const group = {
      id: "g", label: "Temperature · 2 m above ground", dimensions: [], notGrouped: null,
      fixed: [{ kind: "forecast", values: [{ label: "+24h", number: 24, time: null }] }],
      cells: [{ message: 4, at: [], validTime: null }],
    } as unknown as MessageGroup;
    const row = gribInventory([listing], [group]).sections[0].rows[0];
    assert.deepStrictEqual([row.name, row.meta], ["Temperature · 2 m above ground", "TMP · +24h · member 7"]);
    const named = { ...group, label: "Temperature · 2 m above ground · member 7" } as MessageGroup;
    assert.strictEqual(gribInventory([listing], [named]).sections[0].rows[0].meta, "TMP · +24h", "not said twice");
  });

  test("a NetCDF file's dimension steppers are compact, each its name and value over its slider (#2309)", async () => {
    const p = await provider();
    const lat = [-10, 0, 10];
    const lon = [0, 90, 180, 270];
    const bytes = classicNetcdf(
      [["time", 4], ["member", 3], ["level", 5], ["lat", 3], ["lon", 4]],
      [
        { name: "time", dims: ["time"], attrs: { units: "hours since 2026-12-22 00:00:00" }, values: [0, 6, 12, 18] },
        { name: "member", dims: ["member"], attrs: {}, values: [1, 2, 3] },
        { name: "level", dims: ["level"], attrs: { units: "hPa" }, values: [1000, 850, 700, 500, 250] },
        { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: lat },
        { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: lon },
        {
          name: "air",
          dims: ["time", "member", "level", "lat", "lon"],
          attrs: { units: "K" },
          values: Array.from({ length: 4 * 3 * 5 * 3 * 4 }, (_, i) => 250 + (i % 37)),
        },
      ],
    );
    const opened = await openFile(p, "cube.nc", bytes);
    const { panel } = opened;
    try {
      const first = await panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
      const state = await panel.drive([]);
      assert.ok(!state.text.includes("Pick a field to draw it here."), "no hint line over the list");
      const main = state.steppers!.main;
      assert.deepStrictEqual(main.map((s) => s.dim), [0, 1, 2]);
      const top = Math.min(...main.map((s) => s.box.top));
      const bottom = Math.max(...main.map((s) => s.box.bottom));
      assert.ok(bottom - top <= 220, `three steppers take ${bottom - top} px`);
      for (const s of main) {
        assert.ok(s.sliderBox.top >= s.nameBox.bottom - 1, `dimension ${s.dim}: the slider is under its name`);
        assert.ok(s.sliderBox.right - s.sliderBox.left >= 0.9 * (s.box.right - s.box.left), `dimension ${s.dim}: the slider runs across`);
      }
      assert.strictEqual(main.find((s) => s.dim === 2)?.coordinate, "1000 hPa");
      // A field is drawn, so the exports are usable (#2309).
      assertExports(state, true, "drawn");
    } finally {
      await opened.close();
    }
  });

  test("a GRIB1 file in pascals is listed and slid through in hPa (#2354)", async () => {
    const p = await provider();
    // Level type 210, an isobaric surface in Pa, at 7, 100 and 50 Pa.
    const bytes = Buffer.concat([grib1Level(210, 7), grib1Level(210, 100), grib1Level(210, 50)]);
    const groups = loadNative()!.open(bytes).messageGroups();
    assert.strictEqual(groups.length, 1, "one group of three levels");
    assert.strictEqual(groups[0].displayLevelType, "(hPa) Isobaric surface");
    const opened = await openFile(p, "pascals.grib1", bytes);
    const { panel } = opened;
    try {
      const first = await panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
      assert.strictEqual(first.messageIndex, 1, "the highest pressure first: 1 hPa");
      let state = await panel.drive([]);
      const row = state.inventory!.rows[0];
      assert.strictEqual(row.name, groups[0].label);
      assert.match(row.name, / · \(hPa\) Isobaric surface$/);
      assert.match(row.meta, /3 levels/);
      assert.deepStrictEqual(
        state.groupSteppers!.sliders.map(({ name, text, place }) => ({ name, text, place })),
        [{ name: "Level", text: "1 hPa", place: "(1 of 3)" }],
      );
      const from = panel.sent.length;
      state = await slide(panel, 0, 2);
      const drawn = await panel.waitSent(drawnOrRefused, from, "0.07 hPa drawn");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      assert.strictEqual(drawn.messageIndex, 0, "message 0 is 7 Pa");
      state = await panel.drive([]);
      assert.strictEqual(state.groupSteppers!.sliders[0].text, "0.07 hPa");
      assert.ok(!/\(Pa\)|\d Pa\b/.test(state.text), "no level reads in Pa");
    } finally {
      await opened.close();
    }
  });

  test("a GRIB1 layer in kPa reads in hPa in a row's Details (#2354)", () => {
    const messages = [grib1Level(101, (50 << 8) | 100)];
    const h = loadNative()!.open(Buffer.concat(messages));
    const listings = messages.map((_, i) => h.messageListing(i));
    assert.deepStrictEqual(listings.map((m) => [m.level, m.displayLevel]), [["50 – 100", "500 – 1000"]]);
    const rows = gribInventory(listings, null).sections[0].rows;
    assert.deepStrictEqual(rows.map(levelDetails), [["500 – 1000", "(hPa) Layer between two isobaric levels"]]);
  });

  test("a GRIB1 level coded missing reads as its level type, not as a number (#2364)", () => {
    // Type 210 at 50 Pa, then at 0xFFFF, which eccodes reads as MISSING.
    const messages = [grib1Level(210, 50), grib1Level(210, 0xffff)];
    const h = loadNative()!.open(Buffer.concat(messages));
    const listings = messages.map((_, i) => h.messageListing(i));
    assert.deepStrictEqual(listings.map((m) => [m.level, m.displayLevel]), [
      ["50", "0.5"],
      ["(Pa) Isobaric surface", "(hPa) Isobaric surface"],
    ]);
    const groups = h.messageGroups();
    assert.strictEqual(groups.length, 2, "the missing level is a group of its own");
    assert.match(groups[1].notGrouped ?? "", /level is coded missing/);
    const inventory = gribInventory(listings, groups);
    const text = JSON.stringify(inventory);
    assert.ok(!/65535|655\.35/.test(text), `no level reads as a number: ${text}`);
    const rows = inventory.sections.flatMap((s) => s.rows);
    assert.ok(rows.some((r) => / · \(hPa\) Isobaric surface\b/.test(r.name)), rows.map((r) => r.name).join(", "));
  });
});
