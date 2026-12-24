// A count and its noun, for a message: "1 byte", "2 bytes". No imports, so the
// extension and its webview pages both use it.

/** `n` and `noun`, plural unless `n` is one. Pass `plural` where adding an
 *  "s" does not make it. */
export function counted(n: number, noun: string, plural = `${noun}s`): string {
  return `${n} ${n === 1 ? noun : plural}`;
}
