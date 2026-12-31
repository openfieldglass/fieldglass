// What the BUFR page shows, as text and rows (#1998): pure functions the
// page's script and the host's tests both read, so the words a test checks
// are the words the page writes. Nothing here touches the DOM.
//
// A BUFR file is reports, not fields (ADR-0020): the page lists its messages
// and their subsets, shows one subset's report as a table, and draws one
// element of every report at the stations.

import type {
  ApiError,
  ColorRange,
  ElementKey,
  ReportElement,
  ReportEntry,
  ReportMessage,
  ReportRefusal,
  ReportTime,
  ReportValue,
} from "../../api.generated";
import { displayUnits, formatLatLon, formatReading } from "../render-panel/shared";

/** A colormap the page offers, as the addon's registry lists it. */
export interface PageColormap {
  name: string;
  label: string;
  stops: string[];
}

/** What the provider writes into the BUFR page. */
export interface BufrPageData {
  /** The page's number; every message the page sends carries it (#1217). */
  page: number;
  /** The file's name, for the heading. */
  file: string;
  /** Every message `reportMessages` lists, a damaged one included. */
  messages: ReportMessage[];
  /** The elements the reports carry, `reportElements`' list. */
  elements: ReportElement[];
  /** The messages, or the rest of one, whose elements weren't counted, as
   *  lines to show. */
  elementsSkipped: string[];
  /** Whether the reports carry positions, so the map is offered. */
  pointable: boolean;
  /** Why the listing failed, when it did; the page then shows only this. */
  listError: string | null;
  /** The colormaps the picker offers. */
  colormaps: PageColormap[];
  /** What the map starts with. */
  defaults: {
    projection: string;
    colormap: string;
    coastlines: boolean;
    borders: boolean;
    graticule: boolean;
    /** The element drawn on open, or `null` for none. */
    element: ElementKey | null;
  };
}

/** One row of the report table: an element, or the heading of a replication
 *  or of one of its repetitions, at a depth. */
export interface ReportRow {
  kind: "element" | "replication" | "repetition" | "unknown";
  /** How deep in replications the row sits, from 0. */
  depth: number;
  /** The descriptor as WMO writes it, `0 12 101`; empty for a repetition. */
  descriptor: string;
  /** The rank as an `ElementKey` counts it, or `null`. */
  rank: number | null;
  name: string;
  value: string;
  unit: string;
  meaning: string;
}

/** A descriptor's FXXYYY number as WMO writes it: `0 12 101` for 12101. */
export function descriptorText(d: number): string {
  if (!Number.isInteger(d) || d < 0 || d > 399_999) return String(d);
  const s = String(d).padStart(6, "0");
  return `${s[0]} ${s.slice(1, 3)} ${s.slice(3)}`;
}

/** An element key as the picker and the map name it: `0 12 101 #1`. */
export function keyText(k: ElementKey): string {
  return `${descriptorText(k.descriptor)} #${k.rank}`;
}

/** Whether two keys name the same element. */
export function sameKey(a: ElementKey | null | undefined, b: ElementKey | null | undefined): boolean {
  return !!a && !!b && a.descriptor === b.descriptor && a.rank === b.rank;
}

/** A number as the page shows a value: the probe's five figures, or the
 *  whole part where that has more, with a true minus sign. */
export function numberText(v: number): string {
  return formatReading(v, 5, true);
}

/** A value as the table shows it. Text is shown without its trailing
 *  spaces, which pad a character field to its width. A kind a later release
 *  adds shows as no value (the `ReportValue` doc). */
export function valueText(v: ReportValue): string {
  switch (v.kind) {
    case "number":
      return numberText(v.number);
    case "text":
      return v.text.replace(/\s+$/, "");
    case "missing":
      return "missing";
    default:
      return "";
  }
}

/** Whether a unit names a code or flag table, whose figure has a meaning. */
function isCoded(unit: string | null): boolean {
  return !!unit && /\b(code|flag) table\b/i.test(unit);
}

/** Whether a unit names a flag table, whose figure is a set of bits. */
function isFlag(unit: string | null): boolean {
  return !!unit && /\bflag table\b/i.test(unit);
}

/** The table's meaning cell: what a code figure or a flag table's bits
 *  mean. A coded element whose table isn't bundled (the WMO Common Code
 *  tables, a local element's center's own) says so rather than leave the
 *  cell empty, and a figure its table doesn't list says that. A flag
 *  table's 0 is every flag clear (WMO-No. 306, a flag table's bit N set
 *  means its entry N holds): it shows the entries the reader gives for a
 *  clear flag, as 0 31 031's "0 = Data present", and says no flag is set
 *  when the table gives 0 no meaning (#2677). A missing value, all bits
 *  set, has no meanings and so no text. */
export function meaningText(meanings: string[] | null, unit: string | null, value: ReportValue): string {
  if (meanings != null) {
    if (meanings.length > 0) return meanings.join("; ");
    return isFlag(unit) && value.kind === "number" && value.number === 0 ? "(no flag set)" : "(not in the table)";
  }
  if (isCoded(unit) && value.kind === "number") return "(no table bundled)";
  return "";
}

/** A report's entries as table rows, replications nested: a replication's
 *  row, then each repetition's row and its entries one level deeper. */
export function reportRows(entries: readonly ReportEntry[], depth = 0, out: ReportRow[] = []): ReportRow[] {
  for (const e of entries) {
    if (e.kind === "element") {
      out.push({
        kind: "element",
        depth,
        descriptor: descriptorText(e.descriptor),
        rank: e.rank,
        name: e.name ?? (e.descriptor >= 200_000 ? "Characters" : "Not in the tables (skipped)"),
        value: valueText(e.value),
        unit: e.unit ?? "",
        meaning: meaningText(e.meanings, e.unit, e.value),
      });
    } else if (e.kind === "replication") {
      const how = e.factor == null ? "fixed" : `delayed, factor ${descriptorText(e.factor)}`;
      out.push({
        kind: "replication",
        depth,
        descriptor: descriptorText(e.descriptor),
        rank: null,
        name: `Replication, ${e.count} ${e.count === 1 ? "time" : "times"} (${how})`,
        value: "",
        unit: "",
        meaning: "",
      });
      e.repetitions.forEach((rep, i) => {
        out.push({
          kind: "repetition",
          depth: depth + 1,
          descriptor: "",
          rank: null,
          name: `Repetition ${i + 1} of ${e.count}`,
          value: "",
          unit: "",
          meaning: "",
        });
        reportRows(rep, depth + 2, out);
      });
    } else {
      // A kind a later release adds: a row with no value (the type's doc).
      const kind = String((e as { kind: unknown }).kind);
      out.push({ kind: "unknown", depth, descriptor: "", rank: null, name: kind, value: "", unit: "", meaning: "" });
    }
  }
  return out;
}

/** The reader's own reason behind a refusal, without the `parse error: `
 *  its damage is prefixed with, which says what the code already does. */
function detailText(e: ApiError): string {
  const detail = (e as { detail?: unknown }).detail;
  const text = typeof detail === "string" && detail.trim() ? detail.trim() : e.code.replace(/_/g, " ");
  return text.replace(/^parse error: /, "");
}

/** A refusal in words, as a list of messages left out says it: the reader's
 *  own reason, after what kind of refusal it is. */
export function errorText(e: ApiError): string {
  const text = detailText(e);
  return e.code === "decode" ? `damaged: ${text}` : e.code === "unsupported" ? `not read: ${text}` : text;
}

/** Why a message can't be read, as a list of messages left out says it. */
export function refusalText(r: ReportRefusal): string {
  const about = r.descriptor != null ? ` (descriptor ${descriptorText(r.descriptor)})` : "";
  return errorText(r.error) + about;
}

/** Why a message can't be read, as its own row says it (#2389): one plain
 *  sentence, and the reader's own words under it where the sentence does
 *  not hold them. A damaged message's sentence names the damage. */
export function refusalLines(r: ReportRefusal): { sentence: string; detail: string | null } {
  const about = r.descriptor != null ? ` (descriptor ${descriptorText(r.descriptor)})` : "";
  const text = detailText(r.error) + about;
  if (r.error.code === "decode") return { sentence: `This message is damaged: ${text}.`, detail: null };
  if (r.error.code === "unsupported") return { sentence: "Fieldglass doesn't read this message.", detail: text };
  return { sentence: "Fieldglass couldn't read this message.", detail: text };
}

/** The first message with a report the table can show: read, and with a
 *  subset. The page asks for its first report, and the heading counts the
 *  same messages, so the two agree (#2677). */
export function firstReadable(messages: readonly ReportMessage[]): ReportMessage | undefined {
  return messages.find((m) => !m.refusal && (m.subsetCount ?? 0) > 0);
}

/** The heading of a page with no map: no message, none that can be read,
 *  or reports listed that carry no position. */
export function noMapText(messages: readonly ReportMessage[]): string {
  if (messages.length === 0) return "No BUFR message was found in this file.";
  if (!firstReadable(messages)) return "No message in this file can be read, so there is no map.";
  return "These reports carry no position, so there is no map; their reports are listed.";
}

/** Section 1's date and time, `2026-12-11 00:00`; an edition 3 year of the
 *  century as `'26`, since the century isn't stated (`ReportTime`). */
export function timeText(t: ReportTime | null): string {
  if (!t) return "";
  const two = (n: number) => String(n).padStart(2, "0");
  const year = t.year != null ? String(t.year) : t.yearOfCentury != null ? `'${two(t.yearOfCentury)}` : "?";
  return `${year}-${two(t.month)}-${two(t.day)} ${two(t.hour)}:${two(t.minute)}`;
}

/** BUFR Table A's name for a data category, for the ones a reader meets
 *  most; another is its number. */
const CATEGORIES: Record<number, string> = {
  0: "surface data, land",
  1: "surface data, sea",
  2: "vertical soundings",
  3: "vertical soundings (satellite)",
  4: "single level upper-air",
  5: "single level upper-air (satellite)",
  6: "radar data",
  7: "synoptic features",
  11: "BUFR tables",
  12: "surface data (satellite)",
  31: "oceanographic data",
};

/** A message's row in the list: its number, category, subsets and time. */
export function messageLine(m: ReportMessage): string {
  const parts = [`Message ${m.index}`];
  if (m.dataCategory != null) {
    const name = Object.prototype.hasOwnProperty.call(CATEGORIES, m.dataCategory) ? CATEGORIES[m.dataCategory] : null;
    parts.push(name ? `category ${m.dataCategory}, ${name}` : `category ${m.dataCategory}`);
  }
  if (m.subsetCount != null) parts.push(`${m.subsetCount} ${m.subsetCount === 1 ? "subset" : "subsets"}`);
  const t = timeText(m.typicalTime);
  if (t) parts.push(t);
  return parts.join(" · ");
}

/** The note a message gets when it was read with other tables than it
 *  names (ADR-0020 decision 2), or `""`. */
export function tablesNote(m: ReportMessage): string {
  if (m.masterTableVersion == null || m.masterTableVersionUsed == null) return "";
  if (m.masterTableVersion === m.masterTableVersionUsed) return "";
  return `Names master table version ${m.masterTableVersion}; read with version ${m.masterTableVersionUsed}.`;
}

/** Whether an element can be drawn: every kind but text. A code or flag
 *  figure is drawn on the ramp as its number. */
export function drawable(e: Pick<ReportElement, "kind">): boolean {
  return e.kind !== "character";
}

/** The picker's label for an element: name, unit, key and how many reports
 *  have a value for it, as `reportElements` counts them. */
export function elementLabel(e: ReportElement): string {
  const unit = displayUnits(e.unit);
  const name = e.name ?? "unnamed";
  const count = `${e.reports.toLocaleString("en-US")} ${e.reports === 1 ? "report" : "reports"} with a value`;
  return `${name}${unit ? ` (${unit})` : ""} · ${keyText(e.element)} · ${count}`;
}

/** The element the map starts on: the first numeric element of Table B
 *  class 10 or later that some report carries, the first measured quantity
 *  after the identification, time and position classes (0 01 to 0 08).
 *  `null` when there is none. */
export function firstMeasured(elements: readonly ReportElement[]): ElementKey | null {
  const found = elements.find(
    (e) => e.kind === "numeric" && e.reports > 0 && Math.floor(e.element.descriptor / 1000) >= 10 && e.element.descriptor < 100_000,
  );
  return found ? found.element : null;
}

/** One point of the map, as hover and the summary read it. */
export interface MapPoint {
  message: number;
  subset: number;
  lat: number;
  lon: number;
  /** The value, or `null` for a report that carries the element with no
   *  value. */
  value: number | null;
}

/** The text a screen reader is given for the map (#2184's voice): how many
 *  stations there are, how many of them `offView` leaves outside the view,
 *  and the smallest and largest value with where they are, the station's
 *  position and its message and subset. An extreme several stations share
 *  says how many, and names the first. The extremes are the stations'
 *  values, which the color bar spans too: the page sets no range of its
 *  own. */
export function pointsSummary(points: readonly MapPoint[], unit: string | null, offView = 0): string {
  const n = points.length;
  if (n === 0) return "No report with this element has a position, so nothing is drawn.";
  const stations = (k: number) => k.toLocaleString("en-US") + (k === 1 ? " station" : " stations");
  const shownUnit = displayUnits(unit);
  const value = (v: number) => numberText(v) + (shownUnit ? " " + shownUnit : "");
  const place = (p: MapPoint) => `${formatLatLon(p.lat, p.lon)} (message ${p.message}, subset ${p.subset})`;
  const valued = points.filter((p) => p.value != null) as Array<MapPoint & { value: number }>;
  const without = n - valued.length;
  const extras: string[] = [];
  if (offView > 0) extras.push(`${offView.toLocaleString("en-US")} outside this view`);
  if (without > 0) extras.push(`${without.toLocaleString("en-US")} with no value`);
  const lead = stations(n) + (extras.length > 0 ? `, ${extras.join(" and ")}.` : ".");
  if (valued.length === 0) return `${lead} No station has a value.`;
  let min = valued[0];
  let max = valued[0];
  for (const p of valued) {
    if (p.value < min.value) min = p;
    if (p.value > max.value) max = p;
  }
  const where = (p: MapPoint & { value: number }) => {
    const k = valued.filter((q) => q.value === p.value).length;
    return k > 1 ? `at ${stations(k)}, the first at ${place(p)}` : `at ${place(p)}`;
  };
  if (min.value === max.value) {
    return valued.length === 1
      ? `${lead} Its one station with a value is ${value(min.value)}, at ${place(min)}.`
      : `${lead} All ${stations(valued.length)} with a value are ${value(min.value)}.`;
  }
  return `${lead} Minimum ${value(min.value)} ${where(min)}. Maximum ${value(max.value)} ${where(max)}.`;
}

/** What a hovered point says: its message and subset, and its value. */
export function pointLine(p: MapPoint, unit: string | null): string {
  const shownUnit = displayUnits(unit);
  const v = p.value == null ? "no value" : numberText(p.value) + (shownUnit ? " " + shownUnit : "");
  return `Message ${p.message}, subset ${p.subset}: ${v} at ${formatLatLon(p.lat, p.lon)}`;
}

/** The line under the map for the reports it leaves out: those that carry
 *  the element with no position, and the messages it couldn't read. */
export function leftOutText(positionless: number, skipped: readonly string[]): string {
  const parts: string[] = [];
  if (positionless > 0) {
    const reports = positionless === 1 ? "report with this element has" : "reports with this element have";
    parts.push(`${positionless.toLocaleString("en-US")} ${reports} no position, so ${positionless === 1 ? "it isn't" : "they aren't"} drawn.`);
  }
  if (skipped.length > 0) {
    parts.push(`${skipped.length} ${skipped.length === 1 ? "message was" : "messages were"} not drawn: ${skipped.join("; ")}.`);
  }
  return parts.join(" ");
}

/** The color bar's two ends, `270.15 K` and `290.4 K`, or `null` when there
 *  is no range (no station has a value). */
export function rangeEnds(range: ColorRange, unit: string | null): [string, string] | null {
  if (range.usedMin == null || range.usedMax == null) return null;
  const shownUnit = displayUnits(unit);
  const t = (v: number) => numberText(v) + (shownUnit ? " " + shownUnit : "");
  return [t(range.usedMin), t(range.usedMax)];
}
