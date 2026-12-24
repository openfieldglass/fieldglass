// A message that cannot be drawn says why (#1465).
//
// The table used to answer every such message with "grid dimensions unknown",
// even for a Bi-Fourier message whose Size column showed `N4 M4` on the same
// row. Each case below goes through the real addon and the real editor: the
// table's note and the refusal a Render request gets must name the same cause.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

import { extensionPath, openEditor, provider } from "./real-panel";

const CRATES = path.join(extensionPath(), "..", "crates");

function grib2(name: string): Buffer {
  return Buffer.from(fs.readFileSync(path.join(CRATES, "fieldglass-grib2", "tests", "fixtures", name)));
}

/** DWD's ICON-D2 2 m temperature moved to reference 3, the edge midpoints
 *  DWD's ELAT and ELON give the positions of (#2258). */
function onEdges(): Buffer {
  const b = grib2("icon_d2_t_2m.grib2");
  // §3.101 octet 19: numberOfGridInReference.
  b[gridSection(b) + 18] = 3;
  return b;
}

/** The terrain height from MeteoSwiss's ICON-CH2 horizontal constants
 *  (center 215), without the CLAT and CLON beside it in that file (#2256). */
function meteoSwissHeight(): Buffer {
  const b = Buffer.from(fs.readFileSync(path.join(CRATES, "fieldglass", "tests", "fixtures", "icon_ch2_constants.grib2")));
  return b.subarray(0, Number(b.readBigUInt64BE(8)));
}

/** The §3 grid definition section of a one-message GRIB2 file. */
function gridSection(b: Buffer): number {
  let at = 16;
  while (b[at + 4] !== 3) at += b.readUInt32BE(at);
  return at;
}

/** A GRIB1 message with no grid description section, naming grid `number`. */
function grib1Naming(number: number): Buffer {
  const bds = 12;
  const total = 8 + 28 + bds + 4;
  const m = Buffer.alloc(total);
  m.write("GRIB");
  m[6] = total;
  m[7] = 1;
  m[8 + 2] = 28; // PDS length
  m[8 + 6] = number; // octet 7: predefined grid number
  m[8 + 7] = 0; // octet 8: no GDS, no BMS
  m.write("7777", total - 4);
  return m;
}

interface Case {
  name: string;
  bytes: () => Buffer;
  placement: string;
  /** What the message says about why, as a user reads it. */
  reason: RegExp;
  /** The one button the page offers for it, where it offers one: an ICON
   *  field's grid can be chosen (#1987). */
  button?: RegExp;
  /** What the page's note on an ICON grid says (#2256, #2258), and the text
   *  of each `<code>` in it: the folders where DWD publishes the files. */
  page?: { says: RegExp; quoted: string[] };
}

const CASES: Case[] = [
  {
    name: "Bi-Fourier coefficients",
    bytes: () => grib2("bifourier_ellipse_ieee32.grib2"),
    placement: "no_raster",
    reason: /^Holds bi-Fourier coefficients, which Fieldglass doesn't draw\.$/,
  },
  {
    name: "a GRIB2 grid template this build does not model (3.4)",
    bytes: () => {
      const b = grib2("regular_latlon_surface.grib2");
      b.writeUInt16BE(4, gridSection(b) + 12);
      return b;
    },
    placement: "unsupported",
    reason: /^Uses grid template 3\.4, which Fieldglass doesn't draw\.$/,
  },
  {
    name: "a template this build does not model that states no points",
    bytes: () => {
      const b = grib2("regular_latlon_surface.grib2");
      const at = gridSection(b);
      b.writeUInt16BE(4, at + 12);
      b.writeUInt32BE(0, at + 6); // octets 7-10: number of data points
      return b;
    },
    placement: "no_raster",
    reason: /^Uses grid template 3\.4, which Fieldglass doesn't draw\.$/,
  },
  {
    name: "a GRIB1 data representation type this build does not model (90)",
    bytes: () => {
      const b = Buffer.from(
        fs.readFileSync(path.join(CRATES, "fieldglass-grib1", "tests", "fixtures", "ieee32_cmc_wind.grib1")),
      );
      b[8 + b.readUIntBE(8, 3) + 5] = 90;
      return b;
    },
    placement: "unsupported",
    reason: /^Uses grid type 90, which Fieldglass doesn't draw\.$/,
  },
  {
    name: "a grid that declares no columns",
    bytes: () => {
      const b = grib2("regular_latlon_surface.grib2");
      b.writeUInt32BE(0, gridSection(b) + 30);
      return b;
    },
    placement: "no_raster",
    reason: /^The grid has 0 columns, so there is nothing to draw\.$/,
  },
  {
    name: "a GRIB1 message that states no grid (255)",
    bytes: () => grib1Naming(255),
    placement: "no_raster",
    reason: /^The message has no grid description, so there is no map to draw\.$/,
  },
  {
    name: "a GRIB1 message naming a predefined grid this build lacks",
    bytes: () => grib1Naming(7),
    placement: "predefined_unresolved",
    reason: /^Uses predefined grid 7, which Fieldglass has no definition for\.$/,
  },
  {
    name: "an unstructured grid whose positions are in another file (3.101, #1985)",
    bytes: () => grib2("icon_d2_t_2m.grib2"),
    placement: "grid_unresolved",
    reason: /^Its grid positions are in separate CLAT and CLON files\.$/,
    button: /<button type="button" class="choose-grid">/,
  },
  {
    name: "DWD's edge midpoints, whose positions are its ELAT and ELON (#2258)",
    bytes: onEdges,
    placement: "grid_unresolved",
    reason: /^Its grid positions are in separate ELAT and ELON files\.$/,
    button: /<button type="button" class="choose-grid">/,
    page: {
      says: /^A field in this file is on the edges of grid 47 \(ICON-D2\), whose positions are in two other files, its ELAT and ELON\. DWD publishes them at https:\S+ and https:\S+\.$/,
      quoted: ["https://opendata.dwd.de/weather/nwp/v1/m/icon-d2/p/ELAT/", "https://opendata.dwd.de/weather/nwp/v1/m/icon-d2/p/ELON/"],
    },
  },
  {
    name: "another center's unstructured grid, with no DWD file names (#2256)",
    bytes: meteoSwissHeight,
    placement: "grid_unresolved",
    reason: /^Its grid positions are in separate latitude and longitude files\.$/,
    button: /<button type="button" class="choose-grid">/,
    page: {
      says: /^A field in this file is on grid 2 \(ICON-CH2\), whose positions are in other files, its latitudes and longitudes \(GRIB2 parameters 0\/191\/1 and 0\/191\/2\)\.$/,
      quoted: [],
    },
  },
];

/** The note in the message's row, as text: its marker, and the reason after
 *  it (#2389). */
function noteIn(html: string): { marker: string; reason: string } {
  const cell = /<div class="render-na">([\s\S]*?)<\/div>/.exec(html)?.[1] ?? "";
  const read = (raw: string) => raw.replace(/&#39;/g, "'").replace(/&amp;/g, "&").replace(/&quot;/g, '"');
  return {
    marker: read(/<span class="not-drawn"[^>]*>([^<]*)<\/span>/.exec(cell)?.[1] ?? ""),
    reason: read(/<span class="reason-text">([^<]*)<\/span>/.exec(cell)?.[1] ?? ""),
  };
}

suite("an unrenderable message names its reason (#1465)", () => {
  for (const c of CASES) {
    test(c.name, async () => {
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1465-"));
      const file = path.join(dir, "unrenderable.grib");
      fs.writeFileSync(file, c.bytes());
      const editor = await openEditor(await provider(), file);
      try {
        const { marker, reason } = noteIn(editor.html());
        // Marked apart from its reason, which no longer opens with a prefix
        // of its own (#2389).
        assert.strictEqual(marker, "Not drawn", `the table marks the row: ${editor.html().slice(0, 0)}${marker}`);
        assert.ok(!/dimensions unknown|Render not available|yet\b/.test(reason), `no stale wording: ${reason}`);
        assert.match(reason, c.reason, `${c.name}: ${reason}`);
        // The reason column has a visible header (#2389).
        assert.match(editor.html(), /<th class="render-cell">Why it can't be drawn<\/th>/);
        const buttons = editor.html().match(/<button[^>]*>/g) ?? [];
        if (c.page) {
          const html = editor.html();
          const note = /<div class="grid-needed" role="note">\s*<p>([\s\S]*?)<\/p>/.exec(html)?.[1] ?? "";
          const said = note.replace(/<[^>]+>/g, "").replace(/&#39;/g, "'").replace(/&amp;/g, "&");
          assert.match(said, c.page.says, `${c.name}: ${said}`);
          assert.deepStrictEqual([...note.matchAll(/<code>([^<]*)<\/code>/g)].map((m) => m[1]), c.page.quoted);
          assert.ok(!said.includes("NetCDF"), "no grid file holds these");
        }
        if (c.button) {
          assert.strictEqual(buttons.length, 1, buttons.join(" "));
          assert.match(buttons[0], c.button);
        } else {
          assert.deepStrictEqual(buttons, [], "and nothing to press");
        }
      } finally {
        editor.close();
        fs.rmSync(dir, { recursive: true, force: true });
      }
    });
  }
});
