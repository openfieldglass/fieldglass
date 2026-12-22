// The long native calls, run off the extension host's thread (#1060, #1527,
// #1085).
//
// The extension host runs every extension in the window on one thread, so a
// synchronous render that takes seconds froze all of them. Each long call runs
// as a napi `AsyncTask` on a libuv pool thread, through the addon's `*Async`
// twin of the method (`renderGridAsync` for `renderGrid`), on the handle the
// host opened, so no second copy of a file is opened or held. Cancel sets a
// flag the Rust work checks at each row or chunk, so a canceled call stops
// soon after and the next one starts on a free thread.
//
// The provider calls through {@link OffThread} alone: a request in, a promise
// out, and an `AbortSignal` to cancel it.
//
// No `vscode` here: the unit tests run this file in plain Node. The addon's
// types are imported as types only, so nothing is loaded for them.

import type { AsyncOptions, Handle } from "./native";

/** The handle calls that decode or draw a field, which run off the host's
 *  thread. The calls that only list a file (`count`, `messageListing`,
 *  `variables`, `sliceGrid`, `axisValues`, …) stay on it: they read what the
 *  handle indexed when it opened. */
export const OFF_THREAD_METHODS = [
  "renderGrid",
  "projectOverlay",
  "projectContours",
  "projectVectors",
  "probePixel",
  "zonalMean",
  "decodeLine",
  "decodeLineCombined",
  "exportCsv",
] as const;

export type OffThreadMethod = (typeof OFF_THREAD_METHODS)[number];

/** The handle methods {@link OffThread} runs, as the addon's `Handle`
 *  declares them. Generic so the unit tests can use a stand-in. */
export type OffThreadHandle = {
  [M in OffThreadMethod]: (...args: never[]) => unknown;
};

/** Where a handle's file comes from. Kept for {@link OffThread.register},
 *  which the calls on the handle itself no longer need. */
export type HandleSource = { bytes: Uint8Array } | { store: string };

/** Why a call was given up: the user canceled it, or a newer request of the
 *  same kind replaced it. `code` is `"canceled"` either way, as the addon's
 *  own refusal of a canceled call is, so a host tells it apart from a decode
 *  failure by the code. */
export class CanceledError extends Error {
  readonly code = "canceled";
  /** A newer request replaced this one: nobody is waiting for its answer. */
  readonly superseded: boolean;
  /** The work is stopped, not left to run on. Always so for a cancel. For a
   *  superseded call, only when the newer request reads something else, so
   *  the work it would leave behind is of no use to it: a click on another
   *  field during the field an editor opens on (#2293). */
  readonly stops: boolean;

  constructor(superseded = false, stops = !superseded) {
    super(superseded ? "replaced by a newer request" : "canceled");
    this.name = "CanceledError";
    this.superseded = superseded;
    this.stops = stops;
  }
}

/** Whether `err` is a {@link CanceledError}, or any error carrying its code. */
export function isCanceled(err: unknown): boolean {
  return typeof err === "object" && err !== null && (err as { code?: unknown }).code === "canceled";
}

/** Whether `err` says a newer request replaced the one it ends. */
export function isSuperseded(err: unknown): boolean {
  return err instanceof CanceledError && err.superseded;
}

/** Whether the work a call given up for `reason` was doing is stopped:
 *  anything but a supersede that lets it run on. */
function stopsWork(reason: unknown): boolean {
  return !isSuperseded(reason) || (reason as CanceledError).stops;
}

/** Whether `value` has a `then` method, as a promise does. */
function isThenable(value: unknown): boolean {
  return (
    (typeof value === "object" || typeof value === "function") &&
    value !== null &&
    typeof (value as { then?: unknown }).then === "function"
  );
}

/** Long handle calls with a promise for each, and an `AbortSignal` to cancel.
 *
 *  `signal` follows the WHATWG rules, as the reserved `*Async` names will
 *  (docs/architecture/planned/04-hosts.md): a signal already aborted rejects at
 *  once, and an abort rejects at once with `signal.reason`. Abort with a
 *  {@link CanceledError} whose `superseded` is set when a newer call replaces
 *  this one: the work may then run to its end, and only its answer is
 *  dropped. Any other reason stops the work. */
export interface OffThread<H extends OffThreadHandle> {
  /** `handle[method](...args)`, run elsewhere. */
  run<M extends OffThreadMethod>(
    handle: H,
    method: M,
    args: Parameters<H[M]>,
    signal?: AbortSignal,
  ): Promise<ReturnType<H[M]>>;
  /** Say where `handle`'s file comes from, once, before the first `run` on
   *  it. Nothing needs it now that the calls run on the handle itself
   *  (#1527). */
  register(handle: H, source: HandleSource): void;
  /** `handle` has been closed. Nothing to let go of now: a call on it is
   *  refused by the handle with `code: "closed"` (#1527). */
  forget(handle: H): void;
  /** Stop: every call still waiting rejects. */
  dispose(): void;
  /** `work()`, run on this thread once no native call runs on any handle,
   *  and before the next starts: for a call that changes a handle, which the
   *  addon refuses while a long call holds it (#1987, `attachGridFile`).
   *
   *  `work` is synchronous and must not call this queue: a result that is a
   *  promise, or any thenable, is refused with a `TypeError` rather than
   *  awaited, since one that waited on the queue would never settle. */
  between<T>(work: () => T): Promise<T>;
}

/** What {@link AsyncOffThread} calls on a handle: the addon's `*Async` twin
 *  of each long call (#1085), which takes the call's arguments and then
 *  `{ signal }`, and settles once the native work has stopped. */
export type AsyncHandle = OffThreadHandle & {
  [M in OffThreadMethod as `${M}Async`]: (...args: never[]) => Promise<unknown>;
};

/** `handle[method + "Async"](...args, { signal })`: the twin of `method`. */
function callAsync(handle: AsyncHandle, method: OffThreadMethod, args: unknown[], signal: AbortSignal): Promise<unknown> {
  const twin = handle[`${method}Async`] as unknown as (...a: unknown[]) => Promise<unknown>;
  // `{ signal }` goes in the twin's own last slot, after every argument the
  // synchronous method takes: a call that leaves an optional one out, such
  // as `decodeLine(line)`, is padded with `undefined` so the signal is not
  // read as that option.
  const padded = [...args, ...new Array<undefined>(Math.max(0, (ARITY_OF.get(method) ?? 0) - args.length))];
  return twin.call(handle, ...padded, { signal });
}

/** How many arguments each method takes before its twin's `asyncOptions`.
 *  A method left out fails to compile, and so does an arity that disagrees
 *  with the twin as `native.ts` declares it ({@link ArityMatchesTheAddon}). */
export const ARITY = {
  renderGrid: 2,
  projectOverlay: 3,
  projectContours: 3,
  projectVectors: 2,
  probePixel: 4,
  zonalMean: 1,
  decodeLine: 2,
  decodeLineCombined: 2,
  exportCsv: 2,
} as const satisfies Record<OffThreadMethod, number>;

/** `ARITY` as a map, for the lookup by method name. */
const ARITY_OF = new Map(Object.entries(ARITY) as [OffThreadMethod, number][]);

/** Whether `A` and `B` are the same type. */
type Same<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;

/** For each method, whether the parameter at `ARITY[M]` of `${M}Async`, as
 *  `native.ts` declares it, is `asyncOptions`. tsc holds `ARITY` to
 *  `native.ts` only. `tools/check_native_declarations.py` holds `native.ts`'s
 *  method names to the addon's `index.d.ts`, not their parameters, so a
 *  parameter that drifts between `native.ts` and the addon is caught only by
 *  the Electron tests that call each method on the real addon. */
type ArityChecks = {
  [M in OffThreadMethod]: Same<Parameters<Handle[`${M}Async`]>[(typeof ARITY)[M]], AsyncOptions | null | undefined>;
};

/** Fails to compile when an `ARITY` entry points anywhere but at its twin's
 *  `asyncOptions`: a `false` here names the method that drifted. */
export type ArityMatchesTheAddon = Expect<ArityChecks>;
type Expect<T extends { [M in OffThreadMethod]: true }> = T;

/** A call after {@link AsyncOffThread.dispose}. The addon refuses a call on a
 *  closed handle with the same code. */
function closedHandle(): Error {
  return Object.assign(new Error("the file is closed"), { code: "closed" });
}

interface Job {
  /** The native work: started once nothing runs. */
  start(signal: AbortSignal): Promise<unknown>;
  resolve(value: unknown): void;
  reject(err: unknown): void;
  /** Set once the caller has its answer (an abort): a late one is dropped. */
  settled: boolean;
  /** Undo the abort listener. */
  unlisten(): void;
  /** Stops the native work while it runs. Its own controller, not the
   *  caller's signal: a superseded call is rejected without being stopped. */
  stop: AbortController;
}

/** {@link OffThread} over the addon's `*Async` methods (#1527, #1085).
 *
 *  One queue, one call at a time, in the order asked: a call starts once the
 *  one before it has settled in the addon, so two draws never compete for the
 *  handle or the cores. Aborting a call that waits removes it. Aborting the
 *  running call rejects it at once with `signal.reason` and, unless a newer
 *  call superseded it, stops the native work at its next row or chunk. A
 *  superseded call runs on, and its answer is dropped, until any later
 *  cancel, which stops it too. One superseded by a request that reads
 *  something else (`CanceledError.stops`) is stopped, and the next call
 *  starts at once rather than wait for it: a decode stops only at its next
 *  check, and a GRIB2 complex-packing decode has none until it ends (about
 *  75 ms of HRRR's 1.9 million points), which the field clicked would
 *  otherwise wait out (#2293). The next call waits for the native work to
 *  settle either way.
 *
 *  A refusal keeps the shape the synchronous call throws (`code`, `help`,
 *  `rangeRefusal`, `cause`): the addon throws it on this thread. */
export class AsyncOffThread<H extends AsyncHandle> implements OffThread<H> {
  private readonly waiting: Job[] = [];
  private running: Job | null = null;
  /** Calls superseded and stopped that the queue no longer waits for, until
   *  their native work settles. */
  private readonly stopping = new Set<Job>();
  private disposed = false;

  register(): void {
    // Nothing to open: the call runs on the handle itself.
  }

  forget(): void {
    // Nothing to let go of: the handle refuses calls once it is closed.
  }

  run<M extends OffThreadMethod>(
    handle: H,
    method: M,
    args: Parameters<H[M]>,
    signal?: AbortSignal,
  ): Promise<ReturnType<H[M]>> {
    return this.queue((stop) => callAsync(handle, method, args as unknown[], stop), signal) as Promise<
      ReturnType<H[M]>
    >;
  }

  between<T>(work: () => T): Promise<T> {
    // Run on this thread, as a call of its own in the queue: the one before
    // it has settled in the addon, and the next waits for it.
    return this.queue(() => {
      try {
        const result: unknown = work();
        // Awaited here, a promise that waits on this queue would hold it for
        // good: the queue waits for this call, and this call for the queue.
        if (isThenable(result)) {
          return Promise.reject(new TypeError("OffThread.between takes synchronous work, and was handed a promise"));
        }
        return Promise.resolve(result);
      } catch (err) {
        return Promise.reject(err);
      }
    }) as Promise<T>;
  }

  private queue(start: (signal: AbortSignal) => Promise<unknown>, signal?: AbortSignal): Promise<unknown> {
    if (signal?.aborted) return Promise.reject(signal.reason);
    if (this.disposed) return Promise.reject(closedHandle());
    return new Promise((resolve, reject) => {
      const job: Job = {
        start,
        resolve: resolve as (value: unknown) => void,
        reject,
        settled: false,
        unlisten: () => undefined,
        stop: new AbortController(),
      };
      if (signal) {
        const onAbort = () => this.abort(job, signal.reason);
        signal.addEventListener("abort", onAbort, { once: true });
        job.unlisten = () => signal.removeEventListener("abort", onAbort);
      }
      this.waiting.push(job);
      this.pump();
    });
  }

  dispose(): void {
    this.disposed = true;
    const running = this.running;
    if (running) {
      running.stop.abort();
      this.settle(running, false, closedHandle());
    }
    for (const job of this.waiting.splice(0)) this.settle(job, false, closedHandle());
  }

  /** How many calls wait or run, for tests. */
  get pending(): number {
    return this.waiting.length + (this.running && !this.running.settled ? 1 : 0);
  }

  /** Whether native work is still running, answered or not, for tests. */
  get busy(): boolean {
    return this.running !== null || this.stopping.size > 0;
  }

  private abort(job: Job, reason: unknown): void {
    // A cancel also ends work that a superseded call left running: its answer
    // is dropped all the same, and the user asked for the work to stop.
    const leftover = this.running;
    if (stopsWork(reason) && leftover?.settled) leftover.stop.abort();
    if (job.settled) return;
    const at = this.waiting.indexOf(job);
    if (at >= 0) this.waiting.splice(at, 1);
    else if (job !== this.running) return;
    this.settle(job, false, reason);
    // Superseded: the work runs to its end, which `pump` waits for, unless
    // the newer request has no use for it. Anything else stops it at its
    // next row or chunk.
    if (job === this.running && stopsWork(reason)) {
      job.stop.abort();
      if (isSuperseded(reason)) {
        this.stopping.add(job);
        this.running = null;
        this.pump();
      }
    }
  }

  private settle(job: Job, ok: boolean, value: unknown): void {
    if (job.settled) return;
    job.settled = true;
    job.unlisten();
    if (ok) job.resolve(value);
    else job.reject(value);
  }

  /** Start the next call, if none runs. */
  private pump(): void {
    if (this.running || this.disposed) return;
    const job = this.waiting.shift();
    if (!job) return;
    this.running = job;
    let work: Promise<unknown>;
    try {
      work = job.start(job.stop.signal);
    } catch (err) {
      // Refused before it started: arguments the addon could not read, or a
      // closed handle.
      work = Promise.reject(err);
    }
    const done = (ok: boolean, value: unknown) => {
      if (this.running === job) this.running = null;
      this.stopping.delete(job);
      this.settle(job, ok, value);
      this.pump();
    };
    work.then(
      (value) => done(true, value),
      (err) => done(false, err),
    );
  }
}
