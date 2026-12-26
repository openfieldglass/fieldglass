// What the user is told when a file or store will not open (#1040).
//
// A toast says what happened in plain words and what to do next. The technical
// text (a reader's own error, a path, a metadata file name) is for whoever
// reports the problem, so it goes behind a "Details" button and into the
// extension host log, never into the toast itself.

import * as vscode from "vscode";

import type { LeftOutArray } from "./api.generated";
import { issueUrl, toastClause } from "./reasons";

/** One thing to tell the user: a plain toast, and the technical text behind it. */
export interface Problem {
  /** The toast. Plain words; no reader error text, no file-format terms. */
  summary: string;
  /** What "Details" shows and the log keeps. */
  details: string;
  /** The issue that tracks what stops the file, which the toast offers to
   *  open with {@link VIEW_ISSUE} (#2389). Absent for none. */
  issue?: number;
}

/** The button that shows {@link Problem.details}. */
export const DETAILS = "Details";

/** The button that opens {@link Problem.issue} (#2389). */
export const VIEW_ISSUE = "View issue";

/** How many names a toast lists before it says "and N more". */
const MAX_NAMES = 8;

/** `a, b, c`, or `a, b and 3 more` past {@link MAX_NAMES}. With `and`, a
 *  list that fits ends `b and c`, as in a sentence. */
export function listNames(names: readonly string[], { and = false } = {}): string {
  if (names.length > MAX_NAMES) {
    return `${names.slice(0, MAX_NAMES).join(", ")} and ${names.length - MAX_NAMES} more`;
  }
  if (!and || names.length <= 1) return names.join(", ");
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

/** How many reasons a toast gives before it says there are others. */
const MAX_REASONS = 4;

/** A name from the disk or a store, made safe to put in a toast.
 *
 *  A toast turns `[text](target)` into a link, and a `command:` target runs a
 *  command when clicked. A folder or array name is not ours to trust, so its
 *  brackets and parentheses become the full-width forms, which read the same
 *  and never make a link. Details is shown as plain text and keeps the name
 *  as it is. */
export function toastName(name: string): string {
  return name
    .replace(/\[/g, "\uFF3B")
    .replace(/\]/g, "\uFF3D")
    .replace(/\(/g, "\uFF08")
    .replace(/\)/g, "\uFF09");
}

/** A thrown value as text, without the `Error: ` prefix `String(err)` adds. */
export function errorText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** A folder picked as a Zarr store that is not one. `childStores` are the names
 *  of the folders directly inside it that are stores, in the order to list
 *  them; the toast names them so the user can pick the one they meant.
 *  `partial` says only the first `examined` of its folders were looked at, so
 *  a count is a floor, and no store found does not mean it holds none. */
export function notAStore(
  folderPath: string,
  folderName: string,
  childStores: readonly string[],
  partial = false,
  examined = 0,
): Problem {
  const lead = `Fieldglass: "${toastName(folderName)}" isn't a Zarr store.`;
  const names = childStores.map(toastName);
  const atLeast = partial ? "at least " : "";
  let summary: string;
  if (names.length === 1) {
    summary = `${lead} It contains ${atLeast}one Zarr store, ${names[0]}. Pick that folder instead.`;
  } else if (names.length > 1) {
    summary =
      `${lead} It contains ${atLeast}${names.length} Zarr stores: ${listNames(names)}. ` +
      "Pick one of those.";
  } else if (partial) {
    summary =
      `${lead} Fieldglass looked at only the first ${examined} folders in it, by name, and ` +
      "found no Zarr store. Pick the folder that holds the store's data, often one whose " +
      "name ends in .zarr.";
  } else {
    summary =
      `${lead} Pick the folder that holds the store's data, often one whose name ends in .zarr.`;
  }
  const limit =
    partial && names.length === 0
      ? ` It holds more folders than Fieldglass looks inside, so only the first ${examined}, ` +
        "in name order, were checked for a store."
      : "";
  return {
    summary,
    details:
      `${folderPath} holds none of the files that start a Zarr store: zarr.json, ` +
      ".zmetadata, .zgroup or .zarray. Fieldglass looks for these, not for a .zarr " +
      `name, so a store without the suffix still opens.${limit}`,
  };
}

/** A store that opened but holds nothing a map can be drawn from.
 *
 *  `leftOut` are the arrays the reader did not read, `undrawable` the ones it
 *  read that are no map, and `undecodable` the ones it lists but whose codec
 *  this build does not decode (#1136). Between them they are every array in
 *  the store, so the toast says why for each, grouped by reason in plain words
 *  from each array's code (#1129). An undecodable array already named by
 *  another list is said once, for that list's reason. One the other lists
 *  don't name is an array the store offers as a map, so its reason leads,
 *  in place of what a map needs. The reader's own
 *  reasons, with their dtype and codec spellings, are in Details. */
export function nothingToDraw(
  storePath: string,
  leftOut: readonly LeftOutArray[],
  undrawable: readonly LeftOutArray[] = [],
  undecodable: readonly LeftOutArray[] = [],
): Problem {
  const named = new Set([...leftOut, ...undrawable].map((a) => a.name));
  const unreadable = undecodable.filter((a) => !named.has(a.name));
  // An unreadable array not named by the other two lists is one the store
  // offers as a map, so what a map needs is not why nothing is drawn: the
  // codec is, and that leads (#1136).
  const lead =
    unreadable.length > 0
      ? "Fieldglass: Nothing in this store can be drawn as a map"
      : "Fieldglass: Nothing in this store can be drawn as a map. A map needs a variable " +
        "of numbers with at least two dimensions, such as latitude and longitude";
  // Grouped by the words, in the order a reason first appears.
  const groups = new Map<string, { words: [string, string]; names: string[] }>();
  for (const a of [...unreadable, ...leftOut, ...undrawable]) {
    const words = toastClause(a.cause, toastName, { format: "zarr" });
    const group = groups.get(words[0]) ?? { words, names: [] };
    // Quoted, as a dimension a reason names is (#2389).
    group.names.push(`"${toastName(a.name)}"`);
    groups.set(words[0], group);
  }
  const reasons = [...groups.values()]
    .slice(0, MAX_REASONS)
    .map(({ words, names }) => `${listNames(names, { and: true })} ${names.length === 1 ? words[0] : words[1]}`);
  // Past the cap, the rest are one clause, and Details has every array.
  if (groups.size > MAX_REASONS) reasons.push("other variables can't be drawn for other reasons; Details says why");
  if (reasons.length > 1) reasons[reasons.length - 1] = `and ${reasons[reasons.length - 1]}`;
  const summary =
    reasons.length === 0 ? `${lead}, and this store has none.` : `${lead}. In this store, ${reasons.join("; ")}.`;

  const lines = [`Store: ${storePath}`];
  if (leftOut.length > 0) {
    lines.push("Variables left out, with the reader's reason:");
    for (const l of leftOut) lines.push(`- ${l.name}: ${l.reason}`);
  }
  if (undrawable.length > 0) {
    lines.push("Variables read but not drawable as a map:");
    for (const l of undrawable) lines.push(`- ${l.name}: ${l.reason}`);
  }
  if (unreadable.length > 0) {
    lines.push("Variables listed that Fieldglass doesn't read:");
    for (const l of unreadable) lines.push(`- ${l.name}: ${l.reason}`);
  }
  if (leftOut.length === 0 && undrawable.length === 0 && unreadable.length === 0) {
    lines.push("The store holds no variables.");
  }
  // One issue tracks every variable's cause: the toast offers it. Several
  // are each in the editor's list, where each links its own.
  const issues = new Set([...unreadable, ...leftOut, ...undrawable].map((a) => a.trackingIssue ?? null));
  const [only] = issues;
  const issue = issues.size === 1 && only != null ? only : undefined;
  if (issue !== undefined) lines.push(`Tracked in ${issueUrl(issue)}`);
  return { summary, details: lines.join("\n"), ...(issue !== undefined ? { issue } : {}) };
}

/** A file or store the reader refused. `what` names it the way the user knows
 *  it ("GRIB Edition 2 file", "Zarr store"), and `name` is the file or folder
 *  name. The toast says which of the two it is, by the error's code (#2389):
 *  damage, or something Fieldglass doesn't read. The reader's error goes to
 *  Details: it is the one part a bug report needs, and the one part a user
 *  cannot act on. */
export function couldNotOpen(what: string, name: string, path: string, err: unknown): Problem {
  const code = (err as { code?: unknown } | null)?.code;
  const shown = `"${toastName(name)}"`;
  const store = /\bstore\b/.test(what);
  let summary: string;
  if (code === "decode" || code === "short_read") {
    summary =
      `Fieldglass couldn't open ${shown}: the ${store ? "store" : "file"} looks damaged or cut short. ` +
      "If it was downloaded, download it again.";
  } else if (code === "unsupported") {
    summary = `Fieldglass couldn't open ${shown}: it uses something Fieldglass doesn't read. Details says what.`;
  } else {
    summary = `Fieldglass couldn't open ${shown} as a ${what}. Details has the reason.`;
  }
  return { summary, details: `${path}\n${errorText(err)}` };
}

/** The native module did not load, so nothing can be opened.
 *
 *  Reinstalling helps when the module is missing from the install. When it is
 *  there and still fails (a platform it was not built for, a library the
 *  system lacks) reinstalling changes nothing, so the toast does not offer
 *  it. */
export function nativeNotLoaded(modulePath: string, err: unknown): Problem {
  const missing = (err as { code?: unknown } | null)?.code === "MODULE_NOT_FOUND";
  return {
    summary: missing
      ? "Fieldglass: couldn't find its file reader, so it can't open files. The " +
        "extension may be incompletely installed; reinstalling it may fix this."
      : "Fieldglass: couldn't load its file reader, so it can't open files. Details " +
        "has the error to report.",
    details: `${modulePath}\n${errorText(err)}`,
  };
}

/** Show `problem`: its summary as a toast with a Details button, which opens
 *  the technical text in a dialog, and a View issue button where an issue
 *  tracks it (#2389). The text is logged as well, so it survives
 *  a dismissed toast. Resolves once the user has dismissed the toast, or the
 *  dialog it led to. */
export async function reportProblem(severity: "error" | "warning", problem: Problem): Promise<void> {
  console.error(`[Fieldglass] ${problem.summary}\n${problem.details}`);
  const w = vscode.window;
  const actions = problem.issue !== undefined ? [DETAILS, VIEW_ISSUE] : [DETAILS];
  const choice =
    severity === "error"
      ? await w.showErrorMessage(problem.summary, ...actions)
      : await w.showWarningMessage(problem.summary, ...actions);
  if (choice === VIEW_ISSUE && problem.issue !== undefined) {
    await vscode.env.openExternal(vscode.Uri.parse(issueUrl(problem.issue)));
    return;
  }
  if (choice !== DETAILS) return;
  const dialog = { modal: true, detail: problem.details };
  if (severity === "error") await w.showErrorMessage(problem.summary, dialog);
  else await w.showWarningMessage(problem.summary, dialog);
}
