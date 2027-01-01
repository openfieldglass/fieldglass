// Where the busy box sits (#2687).
//
// The box that says the panel is drawing, with its Cancel (#1060), was fixed
// to the window's top-right corner. That corner holds the drawer's Controls
// button and, on the editor's page, Open in New Panel, so neither could be
// pressed while a slow map was drawn (0.7.0 manual pass, 2026-12-29). It now
// sits in the map image's top-left corner, over the image, and before the
// first image is drawn in the corner of the box the image will fill. Under a
// note that marks the picture as the last one drawn (#1509), it sits below
// the note rather than over its words.
//
// A map shorter or narrower than the box does not cut it off (#2765): the
// box runs past it, over what is under or beside it.
//
// Driven through the real page: the render is held, so the box stays up, and
// the boxes and hits are the page's own layout.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

import { loadNative } from "../../native";
import { atWidth, grib2Fixture, openFile, openPanel, type Opened, unplaceable } from "./header-hosts";
import { inThemes } from "./themed-panel";
import {
  answerToRender,
  classicNetcdf,
  extensionPath,
  holdCalls,
  isType,
  marked,
  openEditor,
  openReal,
  type Box,
  type Msg,
  type PageState,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

const GRIB = () => fs.readFileSync(path.join(extensionPath(), "src", "test", "fixtures", "regular_latlon_surface.grib2"));

const HOSTS = [
  ["the editor", (p: Awaited<ReturnType<typeof provider>>) => openFile(p, "busy.grib2", GRIB()), true],
  ["a render panel", (p: Awaited<ReturnType<typeof provider>>) => openPanel(p, "busy.grib2", GRIB()), false],
] as const;

/** Wide is the window the test host gives the page, with the drawer beside
 *  the map; narrow is under 40rem, with the drawer under it; and very narrow
 *  leaves an image narrower than the box on one line, so it wraps. */
const WIDTHS = [["wide", null], ["narrow", 450], ["very narrow", 250]] as const;

/** A grid of one row, drawn as a strip. */
const SHORT = "single_row_gaussian_n8.grib2";

const EPS = 0.5;
const within = (inner: Box, outer: Box) =>
  inner.left >= outer.left - EPS && inner.top >= outer.top - EPS && inner.right <= outer.right + EPS && inner.bottom <= outer.bottom + EPS;
const meets = (a: Box, b: Box) => a.left < b.right - EPS && b.left < a.right - EPS && a.top < b.bottom - EPS && b.top < a.bottom - EPS;
const same = (a: Box, b: Box) =>
  Math.abs(a.left - b.left) < EPS && Math.abs(a.top - b.top) < EPS && Math.abs(a.right - b.right) < EPS && Math.abs(a.bottom - b.bottom) < EPS;

/** The page once the busy box is up and its show delay has passed. */
async function busyUp(panel: RealPanel): Promise<PageState> {
  let state = await panel.drive([]);
  for (let i = 0; i < 50 && !(state.busy?.shown && state.busy.showDone); i++) {
    await panel.pageTimer(50);
    state = await panel.drive([]);
  }
  assert.ok(state.busy?.shown && state.busy.showDone && state.busy.visibility === "visible", `the busy box is up: ${JSON.stringify(state.busy)}`);
  return state;
}

/** A render panel on the variable `name` of a NetCDF file written for the
 *  test. */
async function netcdfPanel(bytes: Buffer, name: string): Promise<{ panel: RealPanel; close: () => void }> {
  const p = await provider();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2765-"));
  const file = path.join(dir, "short.nc");
  fs.writeFileSync(file, bytes);
  const native = loadNative();
  assert.ok(native, "native binding required");
  const v = native.open(bytes).variables().find((x) => x.name === name);
  assert.ok(v, `${name} is renderable`);
  const editor = await openEditor(p, file);
  const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: v.index }));
  return {
    panel,
    close: () => {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** The busy box is in the map image's top-left corner, clear of the color
 *  bar, and nothing covers its Cancel. */
function assertPlaced(state: PageState, what: string): void {
  const place = state.busyPlace;
  assert.ok(place && place.box, `${what}: the busy box is laid out`);
  const { box, image } = place;
  assert.ok(within(box, image), `${what}: the box ${JSON.stringify(box)} lies in the image ${JSON.stringify(image)}`);
  // Clear of the image's border, not on it.
  assert.ok(box.left - image.left >= 2 && box.top - image.top >= 2, `${what}: the box ${JSON.stringify(box)} is inset in the image ${JSON.stringify(image)}`);
  // In its top-left corner, a margin in from the image's left and top, or
  // from the bottom of a kept picture's note across the top.
  const top = place.keptNote ? place.keptNote.bottom : image.top;
  assert.ok(box.left - image.left < 12 && box.top - top >= 0 && box.top - top < 12,
    `${what}: the box ${JSON.stringify(box)} is in the image's top-left corner ${JSON.stringify(image)}`);
  // On one line it is as wide as what it holds, Cancel last: it does not
  // stretch across the image.
  const cancel = place.cancel;
  assert.ok(cancel, `${what}: Cancel is laid out`);
  if (box.bottom - box.top < 2 * (cancel.bottom - cancel.top)) {
    assert.ok(box.right - cancel.right < 12, `${what}: the box ${JSON.stringify(box)} ends at its Cancel ${JSON.stringify(cancel)}`);
  }
  if (place.colorbar) assert.ok(!meets(box, place.colorbar), `${what}: the box ${JSON.stringify(box)} meets the color bar ${JSON.stringify(place.colorbar)}`);
  assert.strictEqual(place.hits["cancel-work"], true, `${what}: Cancel can be pressed`);
  // What is said over the map takes the pointer from it only at Cancel's box.
  assert.strictEqual(place.mapMiddle, "canvas", `${what}: the map is on top at its middle`);
  // A drag that starts on its words is a pan of the map, not a selection.
  assert.strictEqual(place.userSelect, "none", `${what}: its words cannot be selected`);
}

/** The whole busy box is in sight, on top everywhere, and its Cancel can be
 *  pressed. */
function assertWhole(state: PageState, what: string): void {
  const place = state.busyPlace;
  assert.ok(place && place.box && place.cancel, `${what}: the box and its Cancel are laid out`);
  assert.ok(within(place.box, place.seen), `${what}: the box ${JSON.stringify(place.box)} is cut by ${JSON.stringify(place.seen)}`);
  assert.ok(within(place.cancel, place.seen), `${what}: Cancel ${JSON.stringify(place.cancel)} is cut by ${JSON.stringify(place.seen)}`);
  assert.deepStrictEqual(place.covered, [], `${what}: something is on top of the box`);
  assert.strictEqual(place.hits["cancel-work"], true, `${what}: Cancel can be pressed`);
  // Past the map too, the pointer is not the map's crosshair.
  assert.strictEqual(place.cursor, "default", `${what}: the pointer over the box`);
}

/** While the busy box is up, Controls (and on the editor's page Open in New
 *  Panel) can be pressed: the topmost element at each one's center is the
 *  button. Under 40rem the drawer is under the map, so the page is scrolled
 *  to it first, as a user would, and back after. */
async function assertButtonsFree(panel: RealPanel, state: PageState, viewer: boolean, what: string): Promise<void> {
  const toggle = state.busyPlace?.others["drawer-toggle"];
  assert.ok(toggle, `${what}: Controls is on the page`);
  const middle = (toggle.top + toggle.bottom) / 2;
  const off = middle < 0 || middle > state.viewportHeight;
  const read = off ? await panel.drive([{ id: "drawer-toggle", scroll: true }]) : state;
  try {
    assert.ok(read.busy?.shown, `${what}: the busy box is still up`);
    const hits = read.busyPlace?.hits;
    assert.strictEqual(hits?.["drawer-toggle"], true, `${what}: Controls can be pressed`);
    if (viewer) assert.strictEqual(hits?.["open-new-panel"], true, `${what}: Open in New Panel can be pressed`);
  } finally {
    if (off) await panel.drive([{ id: "body", scroll: true }]);
  }
}

/** Taking the busy box out of the layout moves nothing else on the page. */
async function assertMovesNothing(panel: RealPanel, shown: PageState, what: string): Promise<void> {
  const gone = await panel.drive([{ id: "busy", display: "none" }]);
  await panel.drive([{ id: "busy", display: "" }]);
  assert.ok(gone.busyPlace && !gone.busyPlace.box, `${what}: the box is out of the layout`);
  const before = shown.busyPlace?.others ?? {};
  const after = gone.busyPlace.others;
  const moved = Object.keys(before).filter((id) => !after[id] || !same(before[id], after[id]));
  const appeared = Object.keys(after).filter((id) => !before[id]);
  assert.deepStrictEqual([moved, appeared], [[], []], `${what}: elements moved or appeared as the box went`);
}

suite("The busy box sits on the map (#2687)", () => {
  for (const [host, open, viewer] of HOSTS) {
    for (const [width, px] of WIDTHS) {
      test(`${host}, ${width}: over the image's corner, clear of the buttons and the color bar, moving nothing`, async function () {
        this.timeout(120_000);
        const p = await provider();
        const opened: Opened = await open(p);
        const { panel } = opened;
        try {
          await panel.waitSent(isType("gridReady"), 0, "the first render");
          // The editor's Contents takes the room the drawer needs beside the
          // map in the test host's window, so the wide case puts it away.
          if (viewer && px === null) await panel.drive([{ id: "inventory-toggle", click: true }]);
          const before = px === null ? (await panel.pageTimer(60), await panel.drive([])) : await atWidth(panel, px);
          const drawer = before.layout.drawer;
          assert.ok(drawer && before.layout.renderArea, "the page has a drawer and a map");
          assert.strictEqual(drawer.box.left >= before.layout.renderArea.right - EPS, px === null,
            `${width}: the drawer is ${px === null ? "beside" : "under"} the map`);
          assert.strictEqual(before.busy?.shown, false, "nothing is drawing yet");
          const gate = panel.hold(isType("gridReady"));
          try {
            await panel.drive([{ id: "picker-colormap", value: "plasma" }]);
            const during = await busyUp(panel);
            await assertButtonsFree(panel, during, viewer, `${host}, ${width}`);
            assertPlaced(during, `${host}, ${width}`);
            assert.ok(same(during.image, before.image), `the map moved from ${JSON.stringify(before.image)} to ${JSON.stringify(during.image)}`);
            await assertMovesNothing(panel, during, `${host}, ${width}`);
          } finally {
            await gate.release();
          }
        } finally {
          await opened.close();
        }
      });
    }
  }

  for (const [width, px] of WIDTHS) {
    test(`with no image yet, ${width}: in the corner of the box the image will fill`, async function () {
      this.timeout(120_000);
      const p = await provider();
      // The first draw on open (#2293) is held, so nothing is drawn.
      const hold = holdCalls(p, ["renderGrid"]);
      let opened: Opened | undefined;
      try {
        opened = await openFile(p, "busy.grib2", GRIB());
        const { panel } = opened;
        await waitUntil(() => (hold.held() >= 1 ? true : undefined), "the first draw held");
        if (px === null) await panel.drive([{ id: "inventory-toggle", click: true }]);
        else await atWidth(panel, px);
        const state = await busyUp(panel);
        const drawer = state.layout.drawer;
        assert.ok(drawer && state.layout.renderArea, "the page has a drawer and a map");
        assert.strictEqual(drawer.box.left >= state.layout.renderArea.right - EPS, px === null,
          `${width}: the drawer is ${px === null ? "beside" : "under"} the map`);
        assert.strictEqual(state.canvasPainted, false, "nothing is drawn");
        await assertButtonsFree(panel, state, true, `no image, ${width}`);
        assertPlaced(state, `no image, ${width}`);
        await assertMovesNothing(panel, state, `no image, ${width}`);
      } finally {
        hold.release();
        await opened?.close();
      }
    });
  }

  test("under the note of a kept picture, the box sits below the note, still on the image", async function () {
    this.timeout(120_000);
    const p = await provider();
    const opened = await openPanel(p, "busy.grib2", GRIB());
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      // A color range Rust refuses keeps the picture, marked (#1509).
      let from = panel.sent.length;
      await panel.drive([
        { selector: 'input[name="range-mode"][value="manual"]', checked: true },
        { id: "range-min", value: 300 },
        { id: "range-max", value: 290 },
        { id: "range-max", blur: true },
      ]);
      await panel.waitSent(isType("gridError"), from, "the refused range");
      await panel.pageTimer(60);
      assert.ok((await panel.drive([])).keptNote, "the picture is marked as the last one drawn");
      const gate = panel.hold(isType("gridReady"));
      try {
        from = panel.received.length;
        await panel.drive([{ selector: 'input[name="range-mode"][value="auto"]', checked: true }]);
        await waitUntil(() => panel.received.slice(from).find(isType("rerenderRequest")), "the render Auto asks for");
        const state = await busyUp(panel);
        const place = state.busyPlace;
        assert.ok(place && place.box && place.keptNote, "the box and the note are both up");
        assertPlaced(state, "over a kept picture");
        assert.ok(!meets(place.box, place.keptNote), `the box ${JSON.stringify(place.box)} covers the note ${JSON.stringify(place.keptNote)}`);
        assert.ok(place.box.top >= place.keptNote.bottom - EPS, "and it is below the note");
        assert.ok(Math.abs(place.keptNote.left - place.image.left) < EPS && Math.abs(place.keptNote.right - place.image.right) < EPS,
          `the note ${JSON.stringify(place.keptNote)} goes across the image ${JSON.stringify(place.image)}`);
        await assertMovesNothing(panel, state, "over a kept picture");
      } finally {
        await gate.release();
      }
    } finally {
      await opened.close();
    }
  });

  test("Cancel pressed over the map reads no value and moves no map", async function () {
    this.timeout(120_000);
    const p = await provider();
    const opened = await openPanel(p, "busy.grib2", GRIB());
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      // A warped map, which a drag pans (#1147).
      const from = panel.sent.length;
      await panel.drive([{ id: "picker-projection", value: "equirectangular" }]);
      await panel.waitSent(isType("gridReady"), from, "the warped map");
      await panel.pageTimer(60);
      // A drag that starts on the image pans the map: the check below
      // would see one that starts on Cancel.
      const panned = marked(panel);
      await panel.drag([0.5, 0.5], [0.3, 0.6]);
      assert.strictEqual((await answerToRender(panel, panned, "the pan")).type, "gridReady", "a drag on the image pans the map");
      await panel.pageTimer(60);
      const hold = holdCalls(p, ["renderGrid"]);
      try {
        await panel.drive([{ id: "picker-colormap", value: "plasma" }]);
        await waitUntil(() => (hold.held() >= 1 ? true : undefined), "the draw held");
        const up = await busyUp(panel);
        // A drag that starts on Cancel is not a pan of the map under it.
        const box = up.busyPlace?.box;
        assert.ok(box, "the box is laid out");
        const at: [number, number] = [box.right - 4, (box.top + box.bottom) / 2];
        let asked = panel.received.length;
        await panel.drag({ client: at }, { client: [at[0] + 80, at[1] + 60] }, false, "cancel-work");
        await panel.pageTimer(400);
        assert.deepStrictEqual(panel.received.slice(asked).filter(isType("rerenderRequest")), [], "a drag from Cancel asks for no render");
        // A press of Cancel cancels, and reads no value off the map under it.
        asked = panel.received.length;
        await panel.drive([{ id: "cancel-work", press: true }]);
        await panel.pageTimer(200);
        const said = panel.received.slice(asked).map((m: Msg) => m.type);
        assert.ok(said.includes("cancel"), `Cancel was heard: ${said}`);
        assert.ok(!said.includes("probeRequest"), `and no value was read: ${said}`);
      } finally {
        hold.release();
      }
    } finally {
      await opened.close();
    }
  });
  // A map shorter than the box (#2765): the box runs past its foot, over the
  // X axis and the status lines, and nothing cuts it off or covers it. The
  // single-row grid is drawn about 17, 23 and 30 px tall at these widths.
  for (const [host, open] of [["a render panel", openPanel], ["the editor", openFile]] as const) {
    for (const [px, least, most] of [[250, 0, 24], [300, 0, 24], [360, 26, 34]] as const) {
      test(`${host}: on a map about ${most} px tall at ${px} px, the whole box is seen and Cancel can be pressed`, async function () {
        this.timeout(120_000);
        const p = await provider();
        const opened = await open(p, SHORT, grib2Fixture(SHORT));
        const { panel } = opened;
        try {
          await panel.waitSent(isType("gridReady"), 0, "the first render");
          await atWidth(panel, px);
          const gate = panel.hold(isType("gridReady"));
          try {
            await panel.drive([{ id: "picker-colormap", value: "plasma" }]);
            const state = await busyUp(panel);
            const height = state.image.bottom - state.image.top;
            // The editor's page may give the map less of the width.
            if (host === "a render panel") assert.ok(height >= least && height < most, `the image is ${height} px tall`);
            else assert.ok(height < most, `the image is ${height} px tall`);
            assertWhole(state, `${host} at ${px} px`);
            await assertMovesNothing(panel, state, `${host} at ${px} px`);
            // Pressed out past the map's foot, Cancel is heard and no value read.
            const asked = panel.received.length;
            await panel.drive([{ id: "cancel-work", press: true }]);
            await panel.pageTimer(200);
            const said = panel.received.slice(asked).map((m: Msg) => m.type);
            assert.ok(said.includes("cancel") && !said.includes("probeRequest"), `Cancel was heard, alone: ${said}`);
          } finally {
            await gate.release();
          }
        } finally {
          await opened.close();
        }
      });
    }
  }

  test("on a short map, the box is whole and drawn over what is under it in every theme", async function () {
    this.timeout(180_000);
    const p = await provider();
    const opened = await openPanel(p, SHORT, grib2Fixture(SHORT));
    const { panel } = opened;
    await panel.waitSent(isType("gridReady"), 0, "the first render");
    await atWidth(panel, 300);
    const gate = panel.hold(isType("gridReady"));
    await panel.drive([{ id: "picker-colormap", value: "plasma" }]);
    await busyUp(panel);
    await inThemes(
      { panel, close: () => { void gate.release(); void opened.close(); } },
      [
        ["Default Dark Modern", "vscode-dark"],
        ["Default Light Modern", "vscode-light"],
        ["Default High Contrast", "vscode-high-contrast"],
        ["Default High Contrast Light", "vscode-high-contrast-light"],
      ],
      (state, theme) => {
        assertWhole(state, theme);
        const paint = state.busyPlace?.paint;
        assert.ok(paint && !/rgba\(.*, 0\)|transparent/.test(paint.background), `${theme}: the box hides what is under it: ${paint?.background}`);
        if (theme.includes("Contrast")) assert.ok(!/rgba\(.*, 0\)|transparent/.test(paint.border), `${theme}: the box has a border: ${paint.border}`);
      },
    );
  });

  // A 2 x 366 slice is held to eight times as tall as wide (#1226), and so
  // is narrower than the box.
  test("on a map narrower than the box, the whole box is seen and Cancel can be pressed", async function () {
    this.timeout(120_000);
    const { panel, close } = await netcdfPanel(classicNetcdf([["y", 366], ["x", 2]], [
      { name: "v", dims: ["y", "x"], attrs: {}, values: Array.from({ length: 732 }, (_, i) => i) },
    ]), "v");
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await panel.pageTimer(60);
      const gate = panel.hold(isType("gridReady"));
      try {
        await panel.drive([{ id: "picker-colormap", value: "plasma" }]);
        const state = await busyUp(panel);
        const place = state.busyPlace;
        assert.ok(place && place.box && place.box.right > place.image.right,
          `the box ${JSON.stringify(place?.box)} is wider than the image ${JSON.stringify(place?.image)}`);
        assertWhole(state, "a narrow map");
      } finally {
        await gate.release();
      }
    } finally {
      close();
    }
  });

  // A level x longitude section two levels deep is a strip with an X axis
  // under it, which the box runs over.
  test("on a short cross-section, the box is over the X axis", async function () {
    this.timeout(120_000);
    const { panel, close } = await netcdfPanel(classicNetcdf([["lev", 2], ["lat", 3], ["lon", 200]], [
      { name: "lev", dims: ["lev"], attrs: { units: "millibar", positive: "down" }, values: [500, 1000] },
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-10, 0, 10] },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: Array.from({ length: 200 }, (_, i) => i) },
      { name: "air", dims: ["lev", "lat", "lon"], attrs: {}, values: Array.from({ length: 1200 }, (_, i) => i) },
    ]), "air");
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await atWidth(panel, 300);
      // Y = lev, X = lon.
      const from = panel.sent.length;
      await panel.drive([{ id: "slice-y", value: 0 }, { id: "slice-x", value: 2 }]);
      await panel.waitSent((m: Msg) => m.type === "gridReady" && m.width === 200 && m.height === 2, from, "the section");
      await panel.pageTimer(200);
      const gate = panel.hold(isType("gridReady"));
      try {
        await panel.drive([{ id: "picker-colormap", value: "plasma" }]);
        const state = await busyUp(panel);
        const place = state.busyPlace;
        const axis = place?.others["axis-x"];
        assert.ok(place && place.box && axis, "the section has an X axis");
        assert.ok(meets(place.box, axis), `the box ${JSON.stringify(place.box)} is over the X axis ${JSON.stringify(axis)}`);
        assertWhole(state, "a short cross-section");
      } finally {
        await gate.release();
      }
    } finally {
      close();
    }
  });

  test("on a short map with a kept picture, the note ends at the map's foot and the box is under it", async function () {
    this.timeout(120_000);
    const p = await provider();
    const opened = await openPanel(p, SHORT, grib2Fixture(SHORT));
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await atWidth(panel, 300);
      let from = panel.sent.length;
      await panel.drive([
        { selector: 'input[name="range-mode"][value="manual"]', checked: true },
        { id: "range-min", value: 300 },
        { id: "range-max", value: 290 },
        { id: "range-max", blur: true },
      ]);
      await panel.waitSent(isType("gridError"), from, "the refused range");
      await panel.pageTimer(60);
      const gate = panel.hold(isType("gridReady"));
      try {
        from = panel.received.length;
        await panel.drive([{ selector: 'input[name="range-mode"][value="auto"]', checked: true }]);
        await waitUntil(() => panel.received.slice(from).find(isType("rerenderRequest")), "the render Auto asks for");
        const state = await busyUp(panel);
        const place = state.busyPlace;
        assert.ok(place && place.box && place.keptNote, "the box and the note are both up");
        assert.ok(Math.abs(place.keptNote.bottom - place.image.bottom) < EPS,
          `the note ${JSON.stringify(place.keptNote)} is cut off at the map's foot ${JSON.stringify(place.image)}, no sooner`);
        assert.ok(place.box.top >= place.keptNote.bottom - EPS, "the box is under the note");
        assert.ok(place.box.top - place.keptNote.bottom < 12, "right under it");
        assertWhole(state, "a short map with a kept picture");
      } finally {
        await gate.release();
      }
    } finally {
      await opened.close();
    }
  });

  // A window tall and narrow, then one wide and flat: the box runs past the
  // map's right side, then past its foot. A press out there is not on the
  // map, so a drag from it is not a pan.
  for (const [past, lat, lon] of [
    ["side", [-80, 80], [0, 3]],
    ["foot", [0, 10], [-180, 180]],
  ] as const) {
    test(`a drag from the box out past a small map's ${past} moves no map`, async function () {
      this.timeout(120_000);
      const p = await provider();
      const opened = await openPanel(p, "busy.grib2", GRIB());
      const { panel } = opened;
      try {
        await panel.waitSent(isType("gridReady"), 0, "the first render");
        // A warped map, which a drag pans (#1147).
        const from = panel.sent.length;
        await panel.drive([{ id: "picker-projection", value: "equirectangular" }]);
        await panel.waitSent(isType("gridReady"), from, "the warped map");
        const bounded = panel.sent.length;
        await panel.drive([
          { selector: 'input[name="bounds-mode"][value="manual"]', checked: true },
          { id: "bounds-lat-min", value: lat[0] },
          { id: "bounds-lat-max", value: lat[1] },
          { id: "bounds-lon-min", value: lon[0] },
          { id: "bounds-lon-max", value: lon[1] },
          { id: "bounds-lon-max", blur: true },
        ]);
        await panel.waitSent(isType("gridReady"), bounded, "the window");
        await atWidth(panel, 300);
        const panned = marked(panel);
        // A whole image width, which is past the few pixels that are still a
        // click even on the narrow map.
        await panel.drag([0.5, 0.5], [-0.5, 0.5]);
        assert.strictEqual((await answerToRender(panel, panned, "the pan")).type, "gridReady", "a drag on the image pans the map");
        await panel.pageTimer(60);
        const hold = holdCalls(p, ["renderGrid"]);
        try {
          await panel.drive([{ id: "picker-colormap", value: "plasma" }]);
          await waitUntil(() => (hold.held() >= 1 ? true : undefined), "the draw held");
          const up = await busyUp(panel);
          const place = up.busyPlace;
          assert.ok(place && place.box, "the box is laid out");
          const { box, image } = place;
          assert.ok(past === "side" ? box.right > image.right + 8 : box.bottom > image.bottom + 8,
            `the box ${JSON.stringify(box)} runs past the ${past} of the image ${JSON.stringify(image)}`);
          assertWhole(up, `past the ${past}`);
          // The corner of the box that is off the map this way and on it the
          // other, so that only this edge keeps the press off the map.
          const at: [number, number] = past === "side" ? [box.right - 4, box.top + 4] : [box.left + 4, box.bottom - 4];
          assert.ok(past === "side" ? at[0] > image.right && at[1] < image.bottom : at[1] > image.bottom && at[0] < image.right,
            `${JSON.stringify(at)} is past the ${past} alone of ${JSON.stringify(image)}`);
          const asked = panel.received.length;
          await panel.drag({ client: at }, { client: [at[0] + 80, at[1] + 40] }, false, "busy");
          await panel.pageTimer(400);
          assert.deepStrictEqual(panel.received.slice(asked).filter(isType("rerenderRequest")), [], "a drag from past the map asks for no render");
        } finally {
          hold.release();
        }
      } finally {
        await opened.close();
      }
    });
  }

  // The clip went from the map's box to the picture's own (#2765).
  test("a pan's preview is still cut off at the map's box", async function () {
    this.timeout(120_000);
    const p = await provider();
    const opened = await openPanel(p, "busy.grib2", GRIB());
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      const from = panel.sent.length;
      await panel.drive([{ id: "picker-projection", value: "equirectangular" }]);
      await panel.waitSent(isType("gridReady"), from, "the warped map");
      await panel.pageTimer(60);
      const hold = holdCalls(p, ["renderGrid"]);
      try {
        const before = await panel.drive([]);
        // Dragged right and then left, the render held, so the moved
        // picture stays up.
        for (const to of [0.9, -0.3]) {
          await panel.drag([0.5, 0.5], [to, 0.5]);
          await panel.pageTimer(60);
          const state = await panel.drive([]);
          assert.ok(Math.abs(state.image.left - before.image.left) > 20, "the picture is moved");
          assert.deepStrictEqual(state.busyPlace?.pictureOutside, [], "and cut off at the map's box");
        }
      } finally {
        hold.release();
      }
    } finally {
      await opened.close();
    }
  });

  test("the header's opened list goes over the box, not under it", async function () {
    this.timeout(120_000);
    const p = await provider();
    // A grid nothing places, so the header lists what it can't use.
    const opened = await openPanel(p, "unplaceable.grib2", unplaceable());
    const { panel } = opened;
    try {
      await panel.waitSent((m: Msg) => m.type === "gridReady" || m.type === "gridError", 0, "the first render");
      const gate = panel.hold(isType("gridReady"));
      try {
        await panel.drive([{ id: "picker-colormap", value: "plasma" }]);
        const up = await busyUp(panel);
        assert.strictEqual(up.busyPlace?.hits["cancel-work"], true, "with the list shut, Cancel can be pressed");
        const open = await panel.drive([{ id: "unavailable", open: true }]);
        const list = open.busyPlace?.others["unavailable"];
        assert.ok(open.busy?.shown && list, "the box is up and the list is open");
        assert.strictEqual(open.busyPlace?.hits["cancel-work"], false, "the opened list is over Cancel");
        await panel.drive([{ id: "unavailable", open: false }]);
      } finally {
        await gate.release();
      }
    } finally {
      await opened.close();
    }
  });
});
