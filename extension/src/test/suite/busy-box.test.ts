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
// Driven through the real page: the render is held, so the box stays up, and
// the boxes and hits are the page's own layout.

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";

import { atWidth, grib2Fixture, openFile, openPanel, type Opened, unplaceable } from "./header-hosts";
import {
  answerToRender,
  extensionPath,
  holdCalls,
  isType,
  marked,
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
  // A drag that starts on its words is a pan of the map, not a selection.
  assert.strictEqual(place.userSelect, "none", `${what}: its words cannot be selected`);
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
  // On a flat image the box wraps, and Cancel's line goes on top, inside
  // the image, rather than below it where the map's wrapper cuts it off.
  // An image under about 25 px tall still cuts Cancel off: its middle is
  // that far below the image's top (single_row_gaussian_n8.grib2 at 300 px,
  // 23 px tall).
  for (const [name, px] of [
    ["regular_gaussian_f32.grib2", 250],
    ["single_row_gaussian_n8.grib2", 360],
  ] as const) {
    test(`on the flat image of ${name} at ${px} px, Cancel can be pressed`, async function () {
      this.timeout(120_000);
      const p = await provider();
      const opened = await openPanel(p, name, grib2Fixture(name));
      const { panel } = opened;
      try {
        await panel.waitSent(isType("gridReady"), 0, "the first render");
        await atWidth(panel, px);
        const gate = panel.hold(isType("gridReady"));
        try {
          await panel.drive([{ id: "picker-colormap", value: "plasma" }]);
          const state = await busyUp(panel);
          const place = state.busyPlace;
          assert.ok(place && place.box && place.cancel, "the box and its Cancel are laid out");
          assert.strictEqual(place.hits["cancel-work"], true,
            `Cancel ${JSON.stringify(place.cancel)} can be pressed on the image ${JSON.stringify(place.image)}`);
        } finally {
          await gate.release();
        }
      } finally {
        await opened.close();
      }
    });
  }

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
