// The editor's list of a file's contents, as HTML (#1055), and the view a page
// hands to "Open in New Panel".

import * as assert from "assert";

import { inventoryHtml, reasonLine, type Inventory } from "../../inventory";
import { FALLBACK_REASON } from "../../reasons";
import { MAX_SEED_LENGTH, seedOf, unrenderableReason } from "../../provider";

const HOSTILE = `<img src=x onerror="alert(1)">&"'`;

function inventory(): Inventory {
  return {
    label: `GRIB Edition 2 · 2 messages ${HOSTILE}`,
    note: null,
    sections: [
      {
        id: "messages",
        title: "Messages",
        rows: [
          { target: { kind: "message", index: 0 }, name: `t ${HOSTILE}`, meta: "2 m above ground", reason: null, details: [["Units", HOSTILE]] },
          { target: null, name: "spectral", meta: "", reason: `no raster ${HOSTILE}`, details: [] },
          { target: { kind: "message", index: 2 }, name: "u", meta: "x".repeat(500), reason: null, details: [] },
        ],
      },
      { id: "dimensions", title: "Dimensions", rows: [], chips: ["lat: 3", HOSTILE] },
    ],
  };
}

suite("The editor's list as HTML (#1055)", () => {
  test("every name, value, reason and chip is escaped", () => {
    const html = inventoryHtml(inventory(), null);
    assert.ok(!html.includes("<img"), "no markup from the file gets through");
    assert.ok(!html.includes(`onerror="`), "no attribute from the file gets through");
    assert.ok(html.includes("&lt;img src=x onerror=&quot;alert(1)&quot;&gt;&amp;&quot;&#39;"), html);
  });

  test("a drawable row is a button naming its message; one that can't be drawn says why", () => {
    const html = inventoryHtml(inventory(), { kind: "message", index: 2 });
    assert.match(html, /<button type="button" class="inv-draw" data-message-index="0">/);
    assert.match(html, /<button type="button" class="inv-draw" data-message-index="2" aria-current="true">/);
    assert.strictEqual((html.match(/aria-current/g) ?? []).length, 1, "one row is current");
    // Marked "Not drawn", visibly and with an accessible name, apart from
    // its reason, which has no prefix of its own (#2389).
    assert.match(
      html,
      /<div class="inv-reason"><span class="not-drawn" role="note" aria-label="Not drawn">Not drawn<\/span> <span class="reason-text">no raster &lt;img/,
    );
    assert.ok(!html.includes("Can&#39;t be drawn"), "no old prefix");
    assert.ok(!/data-message-index="1"/.test(html), "the undrawable row has no button");
  });

  test("a row whose cause has a tracking issue links to it, and an ICON row offers its grid files (#2389)", () => {
    const inv = inventory();
    inv.sections[0].rows[1] = {
      target: null,
      name: "ragged",
      meta: "",
      reason: "Uses uneven (rectilinear) chunks, which Fieldglass doesn't read.",
      issue: 2074,
      details: [],
    };
    inv.sections[0].rows.push({
      target: null,
      name: "t_2m",
      meta: "",
      reason: "Its grid positions are in separate CLAT and CLON files.",
      chooseGrid: true,
      details: [],
    });
    const html = inventoryHtml(inv, null);
    assert.ok(
      html.includes('<a class="reason-issue" href="https://github.com/openfieldglass/fieldglass/issues/2074">Issue #2074</a>'),
      "the link sits inline after the reason",
    );
    assert.strictEqual((html.match(/class="reason-issue"/g) ?? []).length, 1, "only the tracked row links");
    assert.match(html, /CLAT and CLON files\.<\/span> <button type="button" class="choose-grid">Choose Grid File…<\/button>/);
    // A row with no reason of its own reads the fallback, and still says
    // nothing of "yet".
    assert.strictEqual(reasonLine({ target: null, name: "x", meta: "", reason: null, details: [] }), FALLBACK_REASON);
    assert.strictEqual(FALLBACK_REASON, "Fieldglass can't draw this variable.", "with nothing in Details to point at");
    // One whose Details hold the reader's reason points at them.
    assert.strictEqual(
      reasonLine({ target: null, name: "x", meta: "", reason: null, fullReason: "parse error: x", details: [] }),
      "Fieldglass can't draw this variable. Details has the reason.",
    );
    const said = [...html.matchAll(/<span class="reason-text">([^<]*)<\/span>/g)].map((m) => m[1]);
    assert.ok(said.length > 0, "the rows have reasons");
    for (const s of said) assert.doesNotMatch(s, /\byet\b|in this build/, "nothing says yet");
  });

  test("a drawable row's long line is cut plain inside its button, and its Details hold the whole", () => {
    const html = inventoryHtml(inventory(), null);
    const button = /<button type="button" class="inv-draw" data-message-index="2">([\s\S]*?)<\/button>/.exec(html);
    assert.ok(button, html);
    // Nothing in the button opens or takes the focus: a disclosure there
    // drew the row on a click meant to open it, and the keyboard could not
    // reach it.
    assert.ok(!/<details|<summary|<a |tabindex/.test(button[1]), button[1]);
    assert.match(button[1], /<span class="inv-meta">x{120}…<\/span>/);
    // The whole line is in the row's Details, behind its own preview.
    const row = /data-message-index="2">[\s\S]*?<\/li>/.exec(html)![0];
    assert.match(row, /<details class="inv-details"><summary aria-label="Details of u">Details<\/summary><dl><dt>Summary<\/dt><dd><details class="long-value"><summary><span class="long-value-preview">x{120}…<\/span><\/summary><div class="long-value-full">x{500}<\/div>/);
  });

  test("a list of nothing current marks no row", () => {
    assert.ok(!inventoryHtml(inventory(), null).includes("aria-current"));
  });
});

suite("A GRIB message with a placement this build doesn't know (#2389)", () => {
  test("points at Details only when the reader gave a reason", () => {
    const later = { placement: "from_the_future", grid: null } as unknown as Parameters<typeof unrenderableReason>[0];
    assert.strictEqual(unrenderableReason({ ...later, placementRefusal: null }), "Fieldglass can't draw this message.");
    assert.strictEqual(
      unrenderableReason({ ...later, placementRefusal: "the grid is laid out some new way" }),
      "Fieldglass can't draw this message. Details has the reason.",
    );
  });
});

suite("The view handed to a new panel (#1055)", () => {
  test("a plain object passes as a copy", () => {
    const seed = { options: { projection: "mollweide" }, drawerOpen: true };
    const out = seedOf(seed);
    assert.deepStrictEqual(out, seed);
    assert.notStrictEqual(out, seed, "a copy, not the page's object");
  });

  test("anything else is dropped", () => {
    for (const bad of [null, undefined, 3, "state", [1, 2], true]) {
      assert.strictEqual(seedOf(bad), undefined, `${JSON.stringify(bad)}`);
    }
    const loop: Record<string, unknown> = {};
    loop.self = loop;
    assert.strictEqual(seedOf(loop), undefined, "a cycle");
    assert.strictEqual(seedOf({ big: "x".repeat(MAX_SEED_LENGTH) }), undefined, "past the size cap");
  });

  test("functions and prototypes don't survive", () => {
    const out = seedOf({ f: () => 1, __proto__: { polluted: true }, n: 1 }) as Record<string, unknown>;
    assert.deepStrictEqual(Object.keys(out), ["n"]);
    assert.strictEqual(({} as Record<string, unknown>).polluted, undefined);
  });
});
