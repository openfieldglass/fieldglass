// What a caller's own signal throws as an `*Async` call starts (#2356),
// through the real built `.node`. The browser module's twin of these cases is
// in `crates/fieldglass-wasm/tests/node/conformance.mjs`, and both hosts
// answer alike: once the signal has passed as one, an exception from its
// `addEventListener`, or from the `aborted` or `reason` getter read for the
// already-aborted check, rejects the call with the value thrown.
//
// No `vscode`: this file also runs under plain mocha against `bin/`
// (`npx mocha --ui tdd out/test/suite/async-signal-start.test.js`).

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";

import type { FieldglassNative, Handle } from "../../native";
import { nativeModulePath } from "../../native-path";

const EXTENSION = path.join(__dirname, "..", "..", "..");
const fixture = (name: string) => fs.readFileSync(path.join(EXTENSION, "src", "test", "fixtures", name));

function addon(): FieldglassNative {
  // The path is built from a closed set of platform and arch tokens.
  // eslint-disable-next-line @typescript-eslint/no-require-imports, security/detect-non-literal-require
  return require(nativeModulePath()) as FieldglassNative;
}

type Started = { threw: unknown } | { err: unknown } | { value: unknown };

/** How a call started under `signal` ended: thrown at once, or settled.
 *  `meanwhile` runs once the call has returned, before it settles. */
async function started(handle: Handle, signal: object, meanwhile?: () => void): Promise<Started> {
  let call: Promise<unknown>;
  try {
    call = handle.decodeAsync(0, null, { signal: signal as AbortSignal });
  } catch (threw) {
    return { threw };
  }
  meanwhile?.();
  try {
    return { value: await call };
  } catch (err) {
    return { err };
  }
}

/** The value a call rejected with; fails when it threw or answered. */
function rejection(got: Started, what: string): unknown {
  if ("threw" in got) return assert.fail(`${what}: the call threw (a ${typeof got.threw}) rather than rejecting`);
  if (!("err" in got)) return assert.fail(`${what}: the call answered`);
  return got.err;
}

suite("a signal that throws as an *Async call starts (#2356)", () => {
  let handle: Handle;
  setup(() => {
    handle = addon().open(fixture("regular_latlon_surface.grib2"));
  });
  teardown(() => handle.close());

  const unprintable = {
    toString: () => {
      throw new Error("no text");
    },
  };
  const values: [string, unknown][] = [
    ["number", 7],
    ["string", "text"],
    ["Error", new Error("mine")],
    ["unprintable object", unprintable],
    ["undefined", undefined],
    ["null", null],
  ];
  for (const [kind, value] of values) {
    test(`an addEventListener that throws a ${kind} rejects the call with it, and its listener is removed`, async () => {
      const added: unknown[] = [];
      const removed: unknown[] = [];
      const got = await started(handle, {
        aborted: false,
        addEventListener(_: string, l: unknown) {
          added.push(l);
          throw value;
        },
        removeEventListener(_: string, l: unknown) {
          removed.push(l);
        },
      });
      assert.strictEqual(rejection(got, kind), value);
      assert.strictEqual(removed.length, 1, "removeEventListener once");
      assert.strictEqual(removed[0], added[0], "the listener added");
      // The handle still works, and its next call can still be stopped.
      const later = handle.decodeAsync(0);
      handle.abortCalls("after");
      await assert.rejects(later, (e) => e === "after");
      assert.ok((await handle.decodeAsync(0)).values.length > 0, "the handle still decodes");
    });
  }

  test("an addEventListener getter that throws on its second read rejects with the value", async () => {
    let reads = 0;
    const got = await started(handle, {
      aborted: false,
      get addEventListener() {
        reads += 1;
        if (reads > 1) throw 5;
        return () => {};
      },
      removeEventListener() {},
    });
    assert.strictEqual(rejection(got, "getter"), 5);
  });

  test("an addEventListener that is no longer a function when called rejects with a TypeError", async () => {
    let reads = 0;
    const got = await started(handle, {
      aborted: false,
      get addEventListener() {
        reads += 1;
        return reads > 1 ? 5 : () => {};
      },
      removeEventListener() {},
    });
    assert.ok(rejection(got, "not a function") instanceof TypeError);
  });

  test("an addEventListener and a removeEventListener that both throw: the call rejects with the first", async () => {
    const got = await started(handle, {
      aborted: false,
      addEventListener() {
        throw 8;
      },
      removeEventListener() {
        throw 9;
      },
    });
    assert.strictEqual(rejection(got, "both throw"), 8);
  });

  test("an addEventListener that aborts the signal and calls the listener before it returns rejects with the reason read at that abort", async () => {
    let reads = 0;
    const signal = {
      aborted: false,
      get reason() {
        reads += 1;
        return `f${reads}`;
      },
      addEventListener(_: string, l: () => void) {
        signal.aborted = true;
        l();
      },
      removeEventListener() {},
    };
    // The caller reads the reason too, before the call settles: the call
    // keeps the one read at the abort, not one read later.
    const got = await started(handle, signal, () => assert.strictEqual(signal.reason, "f2"));
    assert.strictEqual(rejection(got, "re-entrant"), "f1");
  });

  test("an addEventListener that calls the listener, then throws, rejects with the value thrown", async () => {
    const signal = {
      aborted: false,
      reason: "heard",
      addEventListener(_: string, l: () => void) {
        signal.aborted = true;
        l();
        throw 4;
      },
      removeEventListener() {},
    };
    assert.strictEqual(rejection(await started(handle, signal), "heard, then threw"), 4);
  });

  test("an aborted getter that throws on its second read rejects with the value", async () => {
    let reads = 0;
    const got = await started(handle, {
      get aborted() {
        // Only the second read, the already-aborted check, throws: a host
        // that went on and asked again at the end would answer.
        reads += 1;
        if (reads === 2) throw 6;
        return false;
      },
      addEventListener() {},
      removeEventListener() {},
    });
    assert.strictEqual(rejection(got, "aborted getter"), 6);
  });

  test("an aborted signal whose reason getter throws rejects with the value", async () => {
    let reads = 0;
    const got = await started(handle, {
      aborted: true,
      // Only the first read throws: a host that went on and read it again
      // at the end would reject with "later".
      get reason() {
        reads += 1;
        if (reads === 1) throw 11;
        return "later";
      },
      addEventListener() {},
      removeEventListener() {},
    });
    assert.strictEqual(rejection(got, "reason getter"), 11);
  });

  test("a signal aborted while the options are read, whose reason getter throws, rejects with the value", async () => {
    const signal = {
      aborted: false,
      get reason(): unknown {
        throw 12;
      },
      addEventListener() {},
      removeEventListener() {},
    };
    // Read for its keys after the signal has passed the already-aborted check.
    const options = new Proxy(
      {},
      {
        ownKeys() {
          signal.aborted = true;
          return [];
        },
      },
    );
    let got: Started;
    try {
      got = await handle.decodeAsync(0, options, { signal: signal as unknown as AbortSignal }).then(
        (value) => ({ value }),
        (err: unknown) => ({ err }),
      );
    } catch (threw) {
      got = { threw };
    }
    assert.strictEqual(rejection(got, "aborted meanwhile"), 12);
  });
});
