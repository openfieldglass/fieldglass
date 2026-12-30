import * as assert from "assert";

import { anySignal } from "../../abort-signals";

/** How many `abort` listeners `signal` holds, counted by wrapping its
 *  add and remove. */
function counting(controller: AbortController): { count: () => number } {
  const s = controller.signal;
  const live = new Set<unknown>();
  const add = s.addEventListener.bind(s);
  const remove = s.removeEventListener.bind(s);
  s.addEventListener = ((type: string, l: EventListenerOrEventListenerObject, o?: AddEventListenerOptions) => {
    if (type === "abort") live.add(l);
    add(type, l, o);
  }) as typeof s.addEventListener;
  s.removeEventListener = ((type: string, l: EventListenerOrEventListenerObject, o?: EventListenerOptions) => {
    if (type === "abort") live.delete(l);
    remove(type, l, o);
  }) as typeof s.removeEventListener;
  return { count: () => live.size };
}

suite("anySignal, AbortSignal.any for VS Code 1.85's Node (#2682)", () => {
  test("aborts with the reason of whichever signal aborts first", () => {
    for (const which of [0, 1]) {
      const cs = [new AbortController(), new AbortController()];
      const signal = anySignal(cs.map((c) => c.signal));
      assert.strictEqual(signal.aborted, false);
      const reason = new Error(`signal ${which}`);
      cs[which].abort(reason);
      assert.strictEqual(signal.aborted, true);
      assert.strictEqual(signal.reason, reason);
      // The other aborting later changes nothing.
      cs[1 - which].abort(new Error("later"));
      assert.strictEqual(signal.reason, reason);
    }
  });

  test("is aborted already, with the first aborted signal's reason, when one is", () => {
    const live = new AbortController();
    const first = new AbortController();
    const second = new AbortController();
    first.abort("first");
    second.abort("second");
    const signal = anySignal([live.signal, first.signal, second.signal]);
    assert.strictEqual(signal.aborted, true);
    assert.strictEqual(signal.reason, "first");
  });

  test("fires its abort event once", () => {
    const cs = [new AbortController(), new AbortController()];
    const signal = anySignal(cs.map((c) => c.signal));
    let fired = 0;
    signal.addEventListener("abort", () => (fired += 1));
    cs[0].abort();
    cs[1].abort();
    assert.strictEqual(fired, 1);
  });

  test("stops listening to every signal once it aborts, so a long-lived one does not collect listeners", () => {
    const page = new AbortController();
    const held = counting(page);
    for (let i = 0; i < 100; i++) {
      const request = new AbortController();
      anySignal([page.signal, request.signal]);
      request.abort(new Error("replaced"));
    }
    assert.strictEqual(held.count(), 0);
  });

  test("of no signals never aborts", () => {
    assert.strictEqual(anySignal([]).aborted, false);
  });
});
