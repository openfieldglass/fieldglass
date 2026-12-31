// Tab through the drawer in a short editor scrolls only the drawer (#2673).
//
// The drawer is the page's one scroll box for its controls: it sticks under
// the top of the window and is held to the window's height, so focus on a
// control scrolls the drawer to it and leaves the page and the map where
// they are. That held only where the drawer starts at the top of the page.
// In the editor, where the file's list goes above the map, the drawer starts
// under the list, ran past the bottom of a short window by the list's
// height, and Tab to a control in that part scrolled the page, and the map
// with it (about 40 px in the manual pass of 2026-12-29).
//
// Driven through the real pages in a short editor group. A script cannot
// press Tab, so each stop is focused as Tab focuses it, scrolling into view
// (theme-probe's walk, #1059). The drawer as a sheet under the map, in a
// narrow panel (#1054), is not one: it is the bottom of the page, and the
// page scrolls to reach it.

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";
import * as vscode from "vscode";

import { loadNative } from "../../native";
import { extensionPath, isType, openEditor, openReal, provider, type RealPanel } from "./real-panel";
import type { ThemeState } from "./theme-probe";

function fixture(name: string): string {
  return path.join(extensionPath(), "src", "test", "fixtures", name);
}

/** The editor's group made a short strip at the top of the window, as a
 *  user drags a split down. */
async function shortGroup(): Promise<void> {
  await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 1, groups: [{ size: 0.3 }, { size: 0.7 }] });
}

async function oneGroup(): Promise<void> {
  await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
}

/** Wait for the page to be laid out in its new size: a timer the page sets
 *  fires after its resize handlers have run. */
async function laidOut(panel: RealPanel): Promise<void> {
  await new Promise((r) => setTimeout(r, 500));
  await panel.pageTimer(100);
}

/** The page's scroll back at the top, as the walk starts there. */
async function toTop(panel: RealPanel): Promise<void> {
  await panel.drive([{ selector: "body", scroll: true }]);
  await panel.theme({ blur: true });
}

/** Walk every Tab stop in the drawer, from the top of the page unless
 *  `fromTop` is false, and fail if the page scrolled, the map
 *  moved, or a focused control is not inside the drawer's box on screen;
 *  and fail unless the drawer is beside the map, shorter than what it
 *  holds, and scrolled to reach some of it, so the walk is the case. */
async function assertDrawerWalk(panel: RealPanel, what: string, fromTop = true): Promise<ThemeState> {
  if (fromTop) await toTop(panel);
  const before = await panel.drive([]);
  const drawer = before.layout.drawer;
  assert.ok(drawer && drawer.bodyShown, `${what}: the drawer is open`);
  assert.ok(before.layout.renderArea && drawer.box.left >= before.layout.renderArea.right - 0.5,
    `${what}: the drawer is beside the map, not a sheet under it: ${JSON.stringify(drawer.box)}`);
  const state = await panel.theme({
    walk: true,
    within: "#drawer",
    watch: { map: "#canvas", drawer: "#drawer" },
    read: [{ name: "body", selector: "body", props: ["paddingBottom"] }],
  });
  const walk = state.walk ?? [];
  assert.ok(walk.length > 10, `${what}: the walk reached the drawer's controls: ${walk.length}`);
  const vh = before.viewportHeight;
  // Not held shorter than it need be: down to the body's padding at the
  // bottom of the window, which is all the room the page has.
  const pad = Number.parseFloat(state.read.body?.paddingBottom ?? "");
  assert.ok(Math.abs(drawer.box.bottom - (vh - pad)) <= 1.5,
    `${what}: the drawer's bottom ${drawer.box.bottom} is not at the window's ${vh} less the body's padding ${pad}`);
  let scrolledTo = 0;
  for (const stop of walk) {
    const seen = stop.seen!;
    const at = `${what}: Tab to ${stop.at}`;
    assert.ok(stop.landed, `${at} takes the focus`);
    assert.strictEqual(seen.scrollY, before.layout.scrollY, `${at} scrolled the page`);
    assert.strictEqual(seen.rootScrollTop, before.layout.scrollY, `${at} scrolled the root`);
    assert.strictEqual(seen.bodyScrollTop, 0, `${at} scrolled the body`);
    const map = seen.watched.map!;
    assert.ok(Math.abs(map.top - before.image.top) < 0.5 && Math.abs(map.left - before.image.left) < 0.5,
      `${at} moved the map from (${before.image.left}, ${before.image.top}) to (${map.left}, ${map.top})`);
    const box = seen.watched.drawer!;
    assert.ok(box.top >= -0.5 && box.bottom <= vh + 0.5, `${at}: the drawer [${box.top}, ${box.bottom}] runs out of the window [0, ${vh}]`);
    assert.ok(seen.box.top >= box.top - 0.5 && seen.box.bottom <= box.bottom + 0.5,
      `${at}: the control [${seen.box.top}, ${seen.box.bottom}] is outside the drawer [${box.top}, ${box.bottom}]`);
    scrolledTo = Math.max(scrolledTo, seen.scrolled.drawer ?? 0);
  }
  assert.ok(scrolledTo > 0, `${what}: the drawer scrolled to reach its controls, so it is shorter than they are`);
  return state;
}

suite("Tab through the drawer scrolls only the drawer (#2673)", function () {
  this.timeout(180_000);

  teardown(async () => {
    await oneGroup();
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  });

  test("in the editor, with the file's list above the map and with it closed", async () => {
    const p = await provider();
    const panel = await openReal(
      p,
      () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(fixture("regular_latlon_surface.grib2")), "fieldglass.viewer"),
      "editor",
    );
    await panel.waitSent((m) => m.type === "gridReady" || m.type === "gridError", 0, "the message drawn");
    await shortGroup();
    // 680 px: the list goes above the map (under 44rem), and the drawer
    // stays beside the map (over 40rem).
    await panel.drive([
      { id: "body", width: "680px" },
      { selector: 'input[name="range-mode"][value="manual"]', checked: true },
      { id: "overlay-contours", checked: true },
    ]);
    await laidOut(panel);
    const open = await panel.drive([]);
    assert.ok(open.layout.drawer && open.layout.renderArea, "the page has a drawer and a map");
    const list = await panel.theme({ dom: { list: "#inventory", toggle: "#inventory-toggle" } });
    assert.strictEqual(list.dom.toggle?.attrs["aria-expanded"], "true", "the list is open");
    await assertDrawerWalk(panel, "the list above the map");
    // The list's own box, beside it in the Tab order, scrolls on its own too.
    const rows = await panel.theme({ walk: true, within: "#inventory", watch: { map: "#canvas" } });
    for (const stop of rows.walk ?? []) {
      assert.strictEqual(stop.seen!.scrollY, open.layout.scrollY, `Tab to the list's ${stop.at} scrolled the page`);
    }
    // Closed, the list leaves its button above the map.
    await panel.drive([{ id: "inventory-toggle", click: true }]);
    await laidOut(panel);
    await assertDrawerWalk(panel, "the list closed above the map");
    // Opened again, the drawer starts lower again.
    await panel.drive([{ id: "inventory-toggle", click: true }]);
    await laidOut(panel);
    await assertDrawerWalk(panel, "the list opened again");
    // A resize heard with the page scrolled down and the drawer stuck to
    // the top of the window still finds where the drawer starts.
    await panel.drive([{ id: "status-strip", scroll: true }]);
    const down = await panel.drive([]);
    const stuck = open.layout.drawer!.box.top - down.layout.scrollY;
    assert.ok(down.layout.drawer && down.layout.drawer.box.top > stuck + 0.5, `the drawer is stuck: at ${down.layout.drawer?.box.top}, not ${stuck}`);
    await panel.refit();
    await laidOut(panel);
    await assertDrawerWalk(panel, "a resize heard with the page scrolled");
    // Scrolled down, the drawer stuck under the top of the window has the
    // window's whole height again, and Tab in it still moves only the drawer.
    await panel.drive([{ id: "status-strip", scroll: true }]);
    await laidOut(panel);
    const stuckDown = await panel.drive([]);
    assert.ok(stuckDown.layout.drawer && stuckDown.layout.drawer.box.top > open.layout.drawer!.box.top - stuckDown.layout.scrollY + 0.5,
      `the drawer is stuck: at ${stuckDown.layout.drawer?.box.top}`);
    await assertDrawerWalk(panel, "the drawer stuck with the page scrolled", false);
  });

  test("in a render panel, and comparing two fields", async () => {
    const p = await provider();
    const file = fixture("netcdf4_dimscale.nc");
    const native = loadNative();
    assert.ok(native, "native binding required");
    const temperature = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "temperature");
    assert.ok(temperature, "the fixture has temperature");
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: temperature.index }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await shortGroup();
      await laidOut(panel);
      assert.ok(panel.visible(), "the panel is in front in the short group");
      const alone = await assertDrawerWalk(panel, "a render panel");
      // Field B's steppers in the Compare section make the drawer longer.
      const from = panel.sent.length;
      await panel.drive([{ id: "compare-op", value: "a_minus_b" }]);
      await panel.waitSent(isType("gridReady"), from, "the difference map");
      await laidOut(panel);
      const state = await assertDrawerWalk(panel, "a render panel comparing two fields");
      assert.ok((state.walk ?? []).length > (alone.walk ?? []).length, "the walk reached Field B's controls as well");
    } finally {
      panel.dispose();
      editor.close();
    }
  });
});
