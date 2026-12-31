// The header's two disclosures open over the map: "Not available" (#1036) and
// the note of a turned HEALPix grid (#2672). Each closes with Escape, which
// gives its line the focus, and with a press anywhere but on its opened text.
// A press on the map that closes one only closes it: it neither probes nor
// starts a drag, since the text may have hidden the place pressed. The turned
// grid's note closes when the editor moves to another message (#2731).
//
// Both hosts run the real page through the driver in `real-panel.ts`, over
// committed GRIB2 fixtures: `healpix_n4_ring_lo0.grib2` for the note, and
// `polar_stereographic_surface.grib2` on an Earth too small to place it, as
// `unavailable-controls.test.ts` patches it, for "Not available".

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";

import { loadNative } from "../../native";
import { renderImagePanelHtml } from "../../render-panel";
import { fakeWebview } from "./fake-webview";
import { atWidth, below, HOSTS, openFile } from "./header-hosts";
import { extensionPath, isType, type Msg, type PageState, provider, type RealPanel, waitUntil } from "./real-panel";

const FIXTURES = path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures");

function fixture(name: string): Buffer {
  return fs.readFileSync(path.join(FIXTURES, name));
}

/** The polar stereographic fixture on an Earth of radius 80 km with 100 km
 *  cells, which nothing places, so the page lists what it can't use. */
function unplaceable(): Buffer {
  const bytes = Buffer.from(fixture("polar_stereographic_surface.grib2"));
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

/** One of the two disclosures: its file, its element and the parts a test
 *  presses, and what the page reports of it. */
interface Disclosure {
  name: string;
  file: () => Buffer;
  id: string;
  /** The line, and the opened text. */
  summary: string;
  text: string;
  /** Whether a drag pans its map, drawn equirectangular: a grid nothing
   *  places has no map to pan. */
  drags: boolean;
  read: (s: PageState) => { open: boolean; expanded: string | null; focused: boolean };
}

const DISCLOSURES: Disclosure[] = [
  {
    name: "the turned grid's note",
    file: () => fixture("healpix_n4_ring_lo0.grib2"),
    id: "grid-turned-note",
    summary: "#grid-turned-line",
    text: "#grid-turned-full",
    drags: true,
    read: (s) => {
      const d = s.turnedDisclosure;
      assert.ok(d, "the note is shown");
      return { open: d.open, expanded: d.expanded, focused: d.focused };
    },
  },
  {
    name: '"Not available"',
    file: unplaceable,
    id: "unavailable",
    summary: "#unavailable summary",
    text: "#unavailable ul",
    drags: false,
    read: (s) => {
      const d = s.unavailable;
      assert.ok(d && d.display !== "none", "the line is shown");
      // The native summary says whether it is open itself.
      return { open: d.open, expanded: d.open ? "true" : "false", focused: s.focused === "summary in #unavailable" };
    },
  },
];

const probes = (panel: RealPanel, from: number) => panel.received.slice(from).filter(isType("probeRequest")).length;
const rerenders = (panel: RealPanel, from: number) => panel.received.slice(from).filter(isType("rerenderRequest")).length;

async function pickMessage(panel: RealPanel, index: number): Promise<Msg> {
  const from = panel.sent.length;
  await panel.drive([{ selector: `#inventory button.inv-draw[data-message-index="${index}"]`, click: true }]);
  return panel.waitSent(isType("gridReady"), from, `message ${index} drawn`);
}

suite("The header's disclosures close with Escape or a press elsewhere (#2731)", function () {
  this.timeout(120_000);

  for (const [host, open] of HOSTS) {
    for (const d of DISCLOSURES) {
      test(`Escape closes ${d.name} in ${host} and gives its line the focus`, async () => {
        const opened = await open(await provider(), "file.grib2", d.file());
        const { panel } = opened;
        try {
          await panel.waitSent(isType("gridReady"), 0, "the first render");
          const shut = await atWidth(panel, 300);
          assert.strictEqual(d.read(shut).open, false, "it starts closed");
          const top = below(shut);

          const opening = await panel.drive([{ id: d.id, open: true }]);
          assert.strictEqual(d.read(opening).open, true, "a click on the line opens it");
          assert.strictEqual(d.read(opening).focused, false, "a script's click leaves the focus where it was");

          const pressed = await panel.drive([{ id: "body", key: "Escape" }]);
          const after = d.read(pressed);
          assert.strictEqual(after.open, false, "Escape closes it");
          assert.strictEqual(after.expanded, "false", "and its line says so");
          assert.ok(after.focused, `the focus goes to its line, not ${pressed.focused}`);
          assert.strictEqual(pressed.toolbar.keyPrevented, true, "the page takes the Escape it used");
          await panel.pageTimer(60);
          const settled = await panel.drive([]);
          assert.strictEqual(d.read(settled).expanded, "false", "the toggle leaves it so");
          assert.strictEqual(below(settled), top, "the map moved");

          // With nothing open, Escape is left to VS Code.
          const idle = await panel.drive([{ id: "body", key: "Escape" }]);
          assert.strictEqual(idle.toolbar.keyPrevented, false, "the page takes an Escape it has no use for");
        } finally {
          await opened.close();
        }
      });

      test(`a press elsewhere closes ${d.name} in ${host}, and on the map only closes it`, async () => {
        const opened = await open(await provider(), "file.grib2", d.file());
        const { panel } = opened;
        try {
          await panel.waitSent(isType("gridReady"), 0, "the first render");
          if (d.drags) {
            // A drag pans a lat/lon map.
            const from = panel.sent.length;
            await panel.drive([{ id: "picker-projection", value: "equirectangular" }]);
            await panel.waitSent(isType("gridReady"), from, "the equirectangular map");
          }
          const shut = await atWidth(panel, 300);
          const top = below(shut);

          // A press on the opened text, or on the line itself, is its own.
          let state = await panel.drive([{ selector: d.summary, press: true }]);
          assert.strictEqual(d.read(state).open, true, "a press on the line opens it");
          state = await panel.drive([{ selector: d.text, press: true }]);
          assert.strictEqual(d.read(state).open, true, "a press on its text leaves it open");
          state = await panel.drive([{ selector: d.summary, press: true }]);
          assert.strictEqual(d.read(state).open, false, "a press on the line closes it");

          // On the map: the press closes it and does nothing else.
          await panel.drive([{ selector: d.summary, press: true }]);
          const asked = panel.received.length;
          await panel.probe(0.9);
          await panel.pageTimer(60);
          state = await panel.drive([]);
          assert.strictEqual(d.read(state).open, false, "a press on the map closes it");
          assert.strictEqual(d.read(state).expanded, "false");
          assert.strictEqual(probes(panel, asked), 0, "the press that closed it probed");
          assert.strictEqual(below(state), top, "the map moved");
          // The next one probes.
          await panel.probe(0.9);
          await waitUntil(() => (probes(panel, asked) === 1 ? true : undefined), "the next click's probe");

          // Nor does it start a drag, which would ask for the window dragged to.
          await panel.drive([{ selector: d.summary, press: true }]);
          const dragFrom = panel.received.length;
          await panel.drag([0.5, 0.5], [0.8, 0.5]);
          await panel.pageTimer(300);
          state = await panel.drive([]);
          assert.strictEqual(d.read(state).open, false, "a drag on the map closes it");
          assert.strictEqual(rerenders(panel, dragFrom), 0, "the press that closed it dragged the map");
          if (d.drags) {
            // The next one drags.
            await panel.drag([0.5, 0.5], [0.8, 0.5]);
            await waitUntil(() => (rerenders(panel, dragFrom) > 0 ? true : undefined), "the next drag's render");
          }

          // Elsewhere: the heading.
          await panel.drive([{ selector: d.summary, press: true }]);
          state = await panel.drive([{ id: "title-line", press: true }]);
          assert.strictEqual(d.read(state).open, false, "a press on the heading closes it");
          assert.strictEqual(below(state), top, "the map moved");
          // And takes nothing from the map's next click.
          const later = panel.received.length;
          await panel.probe(0.9);
          await waitUntil(() => (probes(panel, later) === 1 ? true : undefined), "the click's probe after the heading's press");
        } finally {
          await opened.close();
        }
      });
    }
  }

  // Escape closes what is open whatever has the focus, but takes the focus
  // only from the page itself or from inside a disclosure.
  for (const [host, open] of HOSTS) {
    test(`Escape leaves the focus on a control outside the disclosures in ${host}`, async () => {
      const opened = await open(await provider(), "file.grib2", DISCLOSURES[0].file());
      const { panel } = opened;
      try {
        await panel.waitSent(isType("gridReady"), 0, "the first render");
        await panel.drive([{ id: "grid-turned-note", open: true }, { id: "width-coastline", focus: true }]);
        const state = await panel.drive([{ id: "width-coastline", key: "Escape" }]);
        assert.strictEqual(DISCLOSURES[0].read(state).open, false, "Escape closes the note");
        assert.match(state.focused ?? "", /^input#width-coastline/, "the focus stays in the field");
      } finally {
        await opened.close();
      }
    });

    test(`Escape from the note's line, with both open, gives that line the focus in ${host}`, async () => {
      const opened = await open(await provider(), "file.grib2", DISCLOSURES[0].file());
      const { panel } = opened;
      try {
        await panel.waitSent(isType("gridReady"), 0, "the first render");
        // A turned grid shows no "Not available" line, so it is shown here.
        await panel.drive([
          { id: "unavailable", unhide: true },
          { selector: "#unavailable summary", focus: true },
          { id: "unavailable", open: true },
          { id: "grid-turned-line", focus: true },
          { id: "grid-turned-note", open: true },
        ]);
        const both = await panel.drive([]);
        assert.ok(both.unavailable?.open && both.turnedDisclosure?.open, "both are open");
        const state = await panel.drive([{ id: "grid-turned-line", key: "Escape" }]);
        assert.strictEqual(state.unavailable?.open, false, "Escape closes \"Not available\"");
        assert.strictEqual(state.turnedDisclosure?.open, false, "and the note");
        assert.ok(state.turnedDisclosure?.focused, `the focus goes back to the note's line, not ${state.focused}`);
      } finally {
        await opened.close();
      }
    });
  }

  // Each line's tooltip is its own text. Chromium 114 (VS Code 1.85) reads
  // such a title as the line's description, after its name, and gives the
  // breadcrumb, named by its label, its text as one: a screen reader read
  // each twice. An empty aria-description stops it, and the tooltip stays.
  // (Measured over CDP on both versions; the harness can't read the tree.)
  test("the header's lines give no description that repeats them", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const meta = native.open(fixture("healpix_n4_ring_lo0.grib2")).message(0);
    const html = renderImagePanelHtml(fakeWebview(), meta, "summary", [], []);
    for (const [what, tag] of [
      ["the breadcrumb", /<div class="breadcrumb" id="breadcrumb"[^>]*>/],
      ["the heading", /<h1 id="title-line"[^>]*>/],
      ["the note's line", /<summary id="grid-turned-line"[^>]*>/],
    ] as const) {
      const found = tag.exec(html);
      assert.ok(found, `${what} is in the page`);
      assert.match(found[0], / aria-description=""/, `${what} has no description`);
    }
  });

  test("the turned grid's note closes when the editor moves to another message", async () => {
    const bytes = Buffer.concat([
      fixture("healpix_n4_ring.grib2"),
      fixture("healpix_n4_ring_lo0.grib2"),
      fixture("healpix_n2_nested_lo100p5.grib2"),
    ]);
    const opened = await openFile(await provider(), "three.grib2", bytes);
    const { panel } = opened;
    const note = DISCLOSURES[0];
    try {
      await pickMessage(panel, 1);
      const top = below(await atWidth(panel, 300));
      assert.strictEqual(note.read(await panel.drive([{ id: note.id, open: true }])).open, true);

      // A render of the same message keeps it open.
      const from = panel.sent.length;
      await panel.drive([{ id: "flip-y", checked: true }]);
      await panel.waitSent(isType("gridReady"), from, "a re-render");
      assert.strictEqual(note.read(await panel.drive([])).open, true, "a re-render of its message closed it");

      // Onto another turned grid.
      await pickMessage(panel, 2);
      let state = await panel.drive([]);
      assert.strictEqual(note.read(state).open, false, "the next turned grid's note opens closed");
      assert.strictEqual(note.read(state).expanded, "false");
      assert.strictEqual(below(state), top, "the map moved");

      // Through a standard grid and back.
      await panel.drive([{ id: note.id, open: true }]);
      await pickMessage(panel, 0);
      assert.strictEqual((await panel.drive([])).turnedDisclosure, null, "a standard grid has no note");
      await pickMessage(panel, 1);
      await panel.pageTimer(60);
      state = await panel.drive([]);
      assert.strictEqual(note.read(state).open, false, "the note comes back closed");
      assert.strictEqual(note.read(state).expanded, "false");
      assert.strictEqual(below(state), top, "the map moved");
    } finally {
      await opened.close();
    }
  });
});
