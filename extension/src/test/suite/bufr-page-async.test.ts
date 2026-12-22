// The BUFR page's addon calls run off the extension host's thread (#1085):
// a stand-in addon whose `*Async` methods answer when told shows what the
// page does while they run. Closing the page aborts its calls and closes the
// file only once the last call has settled, and nothing is written or posted
// to a page that went away.

import * as assert from "assert";
import * as vscode from "vscode";

import { BufrPages } from "../../bufr-page";
import type { FieldglassNative } from "../../native";

/** One call the stand-in was asked, and how to settle it. */
interface Call {
  method: string;
  signal: AbortSignal;
  answer(value: unknown): void;
}

/** A stand-in addon with one file, its calls and its `close`s recorded. */
function standIn() {
  const calls: Call[] = [];
  let closed = 0;
  let syncCalls = 0;
  const pending = (method: string) => (...args: unknown[]) => {
    const { signal } = args[args.length - 1] as { signal: AbortSignal };
    return new Promise((resolve) => calls.push({ method, signal, answer: resolve }));
  };
  const handle = new Proxy(
    {
      close: () => {
        closed++;
      },
    } as Record<string, unknown>,
    {
      get(target, name: string) {
        if (name in target) return target[name];
        if (name.endsWith("Async")) return pending(name);
        // A synchronous read would block the host's thread.
        return () => {
          syncCalls++;
          throw new Error(`synchronous ${name}`);
        };
      },
    },
  );
  const native = {
    open: () => handle,
    colormaps: () => [{ name: "viridis", label: "Viridis", stops: [] }],
    pointsMapAsync: pending("pointsMapAsync"),
    projectPointsOverlayAsync: pending("projectPointsOverlayAsync"),
  } as unknown as FieldglassNative;
  return {
    native,
    calls,
    closed: () => closed,
    syncCalls: () => syncCalls,
    async waitFor(n: number): Promise<void> {
      for (let i = 0; i < 100 && calls.length < n; i++) await new Promise((r) => setImmediate(r));
      assert.ok(calls.length >= n, `${n} calls started, saw ${calls.map((c) => c.method).join(", ")}`);
    },
    answerList(): void {
      for (const c of calls) {
        if (c.method === "reportMessagesAsync") c.answer([]);
        if (c.method === "reportElementsAsync") c.answer({ elements: [], skipped: [] });
        if (c.method === "featureTypesAsync") c.answer(["point"]);
      }
    },
  };
}

/** A stand-in panel: what was written to its page and posted to it. */
function panel() {
  const html: string[] = [];
  const posted: unknown[] = [];
  const webview = {
    cspSource: "vscode-resource:",
    asWebviewUri: (u: vscode.Uri) => u,
    postMessage: (m: unknown) => {
      posted.push(m);
      return Promise.resolve(true);
    },
  };
  Object.defineProperty(webview, "html", { set: (v: string) => html.push(v) });
  const p = { webview, onDidDispose: () => ({ dispose() {} }) } as unknown as vscode.WebviewPanel;
  return { p, html, posted };
}

const URI = vscode.Uri.file("/stations.bufr");

suite("The BUFR page off the host's thread (#1085)", () => {
  test("the list is read by the *Async calls, and the page is written once they answer", async () => {
    const addon = standIn();
    const pages = new BufrPages();
    const { p, html } = panel();
    const shown = pages.show(p, addon.native, URI, new Uint8Array(), 0);
    await addon.waitFor(3);
    assert.deepStrictEqual(addon.calls.map((c) => c.method).sort(), ["featureTypesAsync", "reportElementsAsync", "reportMessagesAsync"]);
    assert.strictEqual(html.length, 1, "only the reading page while the calls run");
    assert.match(html[0], /Reading stations\.bufr/);
    assert.strictEqual(pages.holders(p), 2, "the page and the running read hold the file");
    addon.answerList();
    await shown;
    assert.strictEqual(html.length, 2);
    assert.match(html[1], /<script nonce=/);
    assert.strictEqual(pages.holders(p), 1, "the read let go once it settled");
    assert.strictEqual(addon.syncCalls(), 0);
    assert.strictEqual(addon.closed(), 0);
  });

  test("closing the page while it reads aborts the reads and closes the file once they settle", async () => {
    const addon = standIn();
    const pages = new BufrPages();
    const { p, html } = panel();
    const shown = pages.show(p, addon.native, URI, new Uint8Array(), 0);
    await addon.waitFor(3);
    pages.forget(p);
    assert.ok(addon.calls.every((c) => c.signal.aborted), "every read is told to stop");
    assert.strictEqual(addon.closed(), 0, "not closed under a running read");
    addon.answerList();
    await shown;
    assert.strictEqual(addon.closed(), 1, "closed once the read settled");
    assert.strictEqual(html.length, 1, "the page that went away is not written");
  });

  test("a report or a drawing asked of a page that goes away is not posted, and the file closes after it", async () => {
    const addon = standIn();
    const pages = new BufrPages();
    const { p, posted } = panel();
    const shown = pages.show(p, addon.native, URI, new Uint8Array(), 0);
    await addon.waitFor(3);
    addon.answerList();
    await shown;

    const report = pages.receive(p, addon.native, { type: "report", page: 0, seq: 1, message: 0, subset: 0 });
    await addon.waitFor(4);
    const draw = pages.receive(p, addon.native, {
      type: "draw",
      page: 0,
      seq: 2,
      element: { descriptor: 12101, rank: 1 },
      projection: "source",
      colormap: "viridis",
      layers: {},
    });
    await addon.waitFor(5);
    const running = addon.calls.slice(3);
    assert.deepStrictEqual(
      running.map((c) => c.method),
      ["reportAsync", "pointsAsync"],
    );
    pages.forget(p);
    assert.ok(running.every((c) => c.signal.aborted), "the page's calls are told to stop");
    assert.strictEqual(addon.closed(), 0, "not closed under a running call");
    for (const c of running) c.answer(c.method === "reportAsync" ? { rows: [] } : null);
    await report;
    await draw;
    assert.deepStrictEqual(posted, [], "nothing posted to a page that went away");
    assert.strictEqual(addon.closed(), 1, "closed once the last call settled");
  });

  test("a report answers on the page while the page is shown", async () => {
    const addon = standIn();
    const pages = new BufrPages();
    const { p, posted } = panel();
    const shown = pages.show(p, addon.native, URI, new Uint8Array(), 0);
    await addon.waitFor(3);
    addon.answerList();
    await shown;
    const report = pages.receive(p, addon.native, { type: "report", page: 0, seq: 7, message: 0, subset: 2 });
    await addon.waitFor(4);
    assert.ok(!addon.calls[3].signal.aborted);
    addon.calls[3].answer({ rows: ["r"] });
    await report;
    assert.deepStrictEqual(posted, [{ type: "report", message: 0, subset: 2, report: { rows: ["r"] }, seq: 7 }]);
  });

  test("quick picker changes leave one drawing running, and only the newest is posted", async () => {
    const addon = standIn();
    const pages = new BufrPages();
    const { p, posted } = panel();
    const shown = pages.show(p, addon.native, URI, new Uint8Array(), 0);
    await addon.waitFor(3);
    addon.answerList();
    await shown;

    // A report asked first is another kind of request: the drawings leave it be.
    const report = pages.receive(p, addon.native, { type: "report", page: 0, seq: 1, message: 0, subset: 0 });
    await addon.waitFor(4);
    const N = 6;
    const draws: Promise<void>[] = [];
    for (let i = 0; i < N; i++) {
      draws.push(
        pages.receive(p, addon.native, {
          type: "draw",
          page: 0,
          seq: 10 + i,
          element: { descriptor: 12101 + i, rank: 1 },
          projection: "source",
          colormap: "viridis",
          layers: { coastlines: true, borders: true },
        }),
      );
    }
    await addon.waitFor(4 + N);
    const reads = addon.calls.slice(4);
    assert.deepStrictEqual(reads.map((c) => c.method), Array(N).fill("pointsAsync"));
    // The list calls before them have answered already.
    const running = addon.calls.slice(3).filter((c) => !c.signal.aborted);
    assert.deepStrictEqual(
      running.map((c) => c.method),
      ["reportAsync", "pointsAsync"],
      "the report and the newest drawing's read run; every older drawing was told to stop",
    );
    assert.strictEqual(running[1], reads[N - 1]);

    // Every read answers, as a stopped call settles: only the newest goes on
    // to draw, and only its drawing is posted.
    const points = (descriptor: number) => ({
      element: { descriptor, rank: 1 },
      name: "t",
      unit: "K",
      message: [0],
      subset: [0],
      lat: [50],
      lon: [8],
      mask: [1],
      values: { data: [280] },
      positionless: 0,
      skipped: [],
    });
    reads.forEach((c, i) => c.answer(points(12101 + i)));
    await addon.waitFor(4 + N + 3);
    const drawing = addon.calls.slice(4 + N);
    assert.deepStrictEqual(
      drawing.map((c) => c.method).sort(),
      ["pointsMapAsync", "projectPointsOverlayAsync", "projectPointsOverlayAsync"],
      "one drawing's map and overlays",
    );
    assert.ok(drawing.every((c) => !c.signal.aborted));
    for (const c of drawing) {
      c.answer(
        c.method === "pointsMapAsync"
          ? { width: 1, height: 1, x: [0], y: [0], rgba: [0, 0, 0, 255], range: {} }
          : { xy: [0, 0], segLengths: [1] },
      );
    }
    await Promise.all(draws);
    addon.calls[3].answer({ rows: [] });
    await report;
    const replies = posted as Array<{ type: string; seq: number; error?: string }>;
    assert.deepStrictEqual(
      replies.map((r) => [r.type, r.seq, r.error]),
      [
        ["drawn", 10 + N - 1, undefined],
        ["report", 1, undefined],
      ],
    );
  });
});
