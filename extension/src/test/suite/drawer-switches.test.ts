// No on/off switch in the drawer moves it (#2685, #2674).
//
// A setting that only matters while its switch is on is dimmed in place,
// keeping its value, rather than hidden: Graticule's spacing, Contours'
// interval and "only", Arrows' components and spacing, Compare's Field B,
// and the Manual fields of Color Range and Bounds. So turning a switch on or
// off changes neither the drawer's length nor where the switch and the next
// section's header sit. In the narrow layout the drawer is a sheet under the
// map, and the status lines between them hold a line each, so the page's
// length holds too. Each switch is checked in a wide panel (18rem drawer) and
// under 40rem, with the drawer (narrow: the page) scrolled to its top and to
// its end, right after the toggle and again once its answer has landed.
//
// Driven through the real panel and the real provider. The GRIB file is a u/v
// pair, so it has the Vectors and Compare rows; the NetCDF file has a
// four-dimensional variable, so its Field B has two steppers.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

import { loadNative } from "../../native";
import {
  classicNetcdf,
  extensionPath,
  isType,
  type Msg,
  openEditor,
  openReal,
  type PageState,
  provider,
  type RealPanel,
} from "./real-panel";

type Action = Parameters<RealPanel["drive"]>[0][number];

function gribFixture(name: string): Buffer {
  const p = path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures", name);
  assert.ok(fs.existsSync(p), `fixture missing: ${p}`);
  return fs.readFileSync(p);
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

/** The GFS fixture as discipline-0 parameter `category`-`number`. */
function gfsAs(category: number, number: number): Buffer {
  const msg = Buffer.from(gribFixture("gfs_c255_latlon.grib2"));
  const s4 = section(msg, 4);
  msg[s4 + 9] = category;
  msg[s4 + 10] = number;
  return msg;
}

/** A u/v pair of GFS winds, as vector-arrows-toggle.test.ts builds it. */
function windFile(dir: string): string {
  const out = path.join(dir, "wind.grib2");
  fs.writeFileSync(out, Buffer.concat([gfsAs(2, 2), gfsAs(2, 3)]));
  return out;
}

/** air(time, level, lat, lon): two steppers for Field B. */
function fourDimFile(dir: string): string {
  const out = path.join(dir, "air4d.nc");
  const [nt, nz, ny, nx] = [3, 2, 5, 8];
  fs.writeFileSync(
    out,
    classicNetcdf(
      [["time", nt], ["level", nz], ["lat", ny], ["lon", nx]],
      [
        { name: "time", dims: ["time"], attrs: { units: "hours since 2024-01-01 00:00:00" }, values: [0, 6, 12] },
        { name: "level", dims: ["level"], attrs: { units: "hPa" }, values: [850, 500] },
        { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-40, -20, 0, 20, 40] },
        { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 45, 90, 135, 180, 225, 270, 315] },
        {
          name: "air",
          dims: ["time", "level", "lat", "lon"],
          attrs: { units: "K" },
          values: Array.from({ length: nt * nz * ny * nx }, (_, i) => 250 + (i % 37)),
        },
      ],
    ),
  );
  return out;
}

/** The page `px` wide, as the narrow-panel tests set it (#1429). */
const pageWidth = (px: number): Action => ({ id: "body", width: `calc(${px}px - 3rem)` });

/** The widths the invariant is checked at: an 18rem drawer beside the map,
 *  and the bottom sheet under 40rem. */
const WIDTHS = [
  { name: "wide", px: 800, narrow: false },
  { name: "narrow", px: 560, narrow: true },
] as const;

interface Switch {
  name: string;
  /** Its key in `geometry.tops`. */
  key: string;
  /** The section header after it, `null` for the last section. */
  next: string | null;
  on: Action[];
  off: Action[];
  /** The answer a toggle asks for, `null` for none. */
  answer: string | null;
  /** Only for the GRIB or the NetCDF panel. */
  only?: "grib" | "netcdf";
}

const SWITCHES: Switch[] = [
  {
    name: "Range Auto/Manual",
    key: "range",
    next: "section-projection",
    on: [{ selector: 'input[name="range-mode"][value="manual"]', checked: true }],
    off: [{ selector: 'input[name="range-mode"][value="auto"]', checked: true }],
    answer: null,
  },
  {
    name: "Bounds Auto/Manual",
    key: "bounds",
    next: "section-overlays",
    on: [{ selector: 'input[name="bounds-mode"][value="manual"]', checked: true }],
    off: [{ selector: 'input[name="bounds-mode"][value="auto"]', checked: true }],
    answer: null,
  },
  { name: "Graticule", key: "graticule", next: "section-compare", on: [{ id: "overlay-graticule", checked: true }], off: [{ id: "overlay-graticule", checked: false }], answer: "overlayReady" },
  { name: "Contours", key: "contours", next: "section-compare", on: [{ id: "overlay-contours", checked: true }], off: [{ id: "overlay-contours", checked: false }], answer: "contourReady" },
  { name: "Arrows", key: "arrows", next: "section-compare", on: [{ id: "overlay-vectors", checked: true }], off: [{ id: "overlay-vectors", checked: false }], answer: "vectorResult", only: "grib" },
  { name: "Compare Operation (GRIB)", key: "compare", next: null, on: [{ id: "compare-op", value: "a_minus_b" }], off: [{ id: "compare-op", value: "" }], answer: "gridReady", only: "grib" },
  { name: "Compare Operation (NetCDF)", key: "compare", next: "section-animate", on: [{ id: "compare-op", value: "a_minus_b" }], off: [{ id: "compare-op", value: "" }], answer: "gridReady", only: "netcdf" },
];

/** What must hold across a toggle: the scroll extent (narrow: the page's),
 *  the drawer's own length, and where the switch and the next header sit. */
function where(s: PageState, sw: Switch, narrow: boolean) {
  const g = s.geometry;
  const at = (key: string | null) => (key === null ? null : g.tops[key] === null ? null : Math.round(g.tops[key]!));
  return {
    extent: narrow ? g.pageScrollHeight : g.drawerScrollHeight,
    drawer: g.drawerScrollHeight,
    trigger: at(sw.key),
    next: at(sw.next),
  };
}

/** The page once nothing in the drawer has moved for a few reads. */
async function settled(panel: RealPanel): Promise<PageState> {
  let last = await panel.drive([]);
  for (let i = 0; i < 20; i++) {
    await new Promise((r) => setTimeout(r, 100));
    const now = await panel.drive([]);
    const same = JSON.stringify(now.geometry) === JSON.stringify(last.geometry);
    last = now;
    if (same) break;
  }
  return last;
}

/** Every drawer section open, so every switch is on screen. */
async function openSections(panel: RealPanel): Promise<void> {
  const ids = (await panel.drive([])).layout.drawer?.sections.map((s) => s.id) ?? [];
  await panel.drive(ids.map((id) => ({ id: `section-${id}`, open: true })));
}

async function openPanel(file: string, send: Msg): Promise<{ panel: RealPanel; close: () => void }> {
  const p = await provider();
  const editor = await openEditor(p, file);
  const panel = await openReal(p, () => editor.send(send));
  const close = () => {
    panel.dispose();
    editor.close();
  };
  try {
    await panel.waitSent(isType("gridReady"), 0, "the first render");
    // Bounds is a row of the lat/lon warps only.
    const from = panel.sent.length;
    await panel.drive([{ id: "picker-projection", value: "equirectangular" }]);
    await panel.waitSent(isType("gridReady"), from, "the render on equirectangular");
    await openSections(panel);
  } catch (e) {
    close();
    throw e;
  }
  return { panel, close };
}

/** One measured toggle: where things sat before, right after, and once the
 *  answer landed, turning the switch on and then off again. */
interface Row {
  panel: string;
  width: string;
  scroll: string;
  name: string;
  before: ReturnType<typeof where>;
  steps: Array<{ step: string; at: ReturnType<typeof where> }>;
}

async function measure(panel: RealPanel, kind: "grib" | "netcdf", rows: Row[]): Promise<void> {
  for (const w of WIDTHS) {
    await panel.drive([pageWidth(w.px)]);
    for (const scroll of ["top", "end"] as const) {
      for (const sw of SWITCHES.filter((s) => !s.only || s.only === kind)) {
        // The drawer scrolls in the wide layout, the page in the narrow one.
        const box = w.narrow ? "body" : "drawer";
        await panel.drive([{ id: box, scrollTo: scroll === "top" ? "start" : "end" }]);
        const before = where(await settled(panel), sw, w.narrow);
        const row: Row = { panel: kind, width: w.name, scroll, name: sw.name, before, steps: [] };
        for (const [state, actions] of [["on", sw.on], ["off", sw.off]] as const) {
          const from = panel.sent.length;
          row.steps.push({ step: `${state}, at once`, at: where(await panel.drive(actions), sw, w.narrow) });
          if (sw.answer) await panel.waitSent(isType(sw.answer), from, `${kind} ${w.name} ${sw.name} ${state}: the answer`);
          row.steps.push({ step: `${state}, answered`, at: where(await settled(panel), sw, w.narrow) });
        }
        rows.push(row);
      }
    }
  }
}

suite("No on/off switch moves the drawer (#2685)", function () {
  this.timeout(600_000);
  let dir: string;
  suiteSetup(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2685-"));
  });
  suiteTeardown(() => fs.rmSync(dir, { recursive: true, force: true }));

  for (const kind of ["grib", "netcdf"] as const) {
    test(`${kind}: each switch leaves the drawer's length, the switch and the next header where they were`, async () => {
      let send: Msg;
      let file: string;
      if (kind === "grib") {
        file = windFile(dir);
        send = { type: "decodeGrid", messageIndex: 0 };
      } else {
        file = fourDimFile(dir);
        const native = loadNative();
        assert.ok(native, "native binding required");
        const air = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "air");
        assert.ok(air, "air is renderable");
        send = { type: "renderVariable", variableIndex: air.index };
      }
      const { panel, close } = await openPanel(file, send);
      const rows: Row[] = [];
      try {
        await measure(panel, kind, rows);
      } finally {
        close();
        // The numbers the PR records, before and after (#2685).
        console.log(`#2685 drawer switches (${kind}): ${JSON.stringify(rows)}`);
      }
      const moved = rows.flatMap((r) =>
        r.steps
          .filter((s) => JSON.stringify(s.at) !== JSON.stringify(r.before))
          .map((s) => `${r.width}, scrolled to the ${r.scroll}, ${r.name} ${s.step}: ${JSON.stringify(r.before)} -> ${JSON.stringify(s.at)}`),
      );
      assert.deepStrictEqual(moved, [], "a switch moved the drawer");
    });
  }

  // The tripwire the owner set (#2685): the drawer's length with every switch
  // off and every section open, at the 18rem drawer and in the bottom sheet
  // (the page's length there), on the four-dimensional NetCDF file. Recorded,
  // not asserted: the PR compares it with master's.
  test("the drawer's length with every switch off is recorded", async () => {
    const file = fourDimFile(dir);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const air = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "air");
    assert.ok(air, "air is renderable");
    const { panel, close } = await openPanel(file, { type: "renderVariable", variableIndex: air.index });
    try {
      const lengths: Record<string, number> = {};
      for (const w of WIDTHS) {
        await panel.drive([pageWidth(w.px)]);
        const g = (await settled(panel)).geometry;
        lengths[w.name] = w.narrow ? g.pageScrollHeight : g.drawerScrollHeight;
        lengths[`${w.name} drawer`] = g.drawerScrollHeight;
      }
      console.log(`#2685 drawer length, every switch off: ${JSON.stringify(lengths)}`);
      assert.ok(lengths.wide > 0 && lengths.narrow > 0);
    } finally {
      close();
    }
  });
});
