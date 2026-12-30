// A signal that aborts when any of several does, for the extension host.
// No imports, so the unit tests load it without VS Code.
//
// `AbortSignal.any` would do this, but Node has it only from 20.3, and VS
// Code 1.85, the oldest the extension supports, runs extensions on Node
// 18.15 (#2682). So the extension builds the signal itself, on every VS Code,
// and the newest runs the same code the oldest does.

/** A signal that aborts, with that signal's reason, as soon as one of
 *  `signals` does, and is already aborted, with the first one's reason, if
 *  one of them is. Once it aborts it stops listening to the others. */
export function anySignal(signals: readonly AbortSignal[]): AbortSignal {
  const out = new AbortController();
  const done = signals.find((s) => s.aborted);
  if (done) {
    out.abort(done.reason);
    return out.signal;
  }
  const listeners = signals.map((s) => {
    const listener = () => {
      for (const [t, l] of listeners) t.removeEventListener("abort", l);
      out.abort(s.reason);
    };
    return [s, listener] as const;
  });
  for (const [s, l] of listeners) s.addEventListener("abort", l, { once: true });
  return out.signal;
}
