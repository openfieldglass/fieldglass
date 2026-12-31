// The color bar as an axis (#1064): its ticks, where they go, and how it is
// drawn. One layout and one paint serve the bar on screen and the bar in an
// exported PNG, so the two cannot differ but for their size, font and colors.
// The page script draws the screen's bar onto a canvas with `paintColorbar`
// and lays a text copy of it over the canvas for a screen reader and a copy;
// Export PNG draws the same layout onto the PNG. Nothing here touches the
// page: `paintColorbar` draws only onto the context it is given.

import { axisDecimals, formatRangeEnd, layoutAxisLabels, niceTicks, rangeEndDecimals } from "./shared";

/** How many steps the bar's ticks aim for between its ends: with the two ends
 *  that is five to seven labels, as the issue asks (#1064), fewer when the
 *  bar is too short to keep them apart. */
export const COLORBAR_TICK_STEPS = 5;

/** What the bar labels: the range the map was painted over, its scale, the
 *  value a diverging map is centered on, and whether the field holds whole
 *  numbers (#1950). */
export interface ColorbarScale {
  min: number;
  max: number;
  log10: boolean;
  /** `ColorRange.center`, `null` when none was asked for. */
  center: number | null;
  whole?: boolean;
}

/** One value the bar labels. `at` is where it sits on the ramp, 0 at the
 *  bottom (the range's min) and 1 at the top. `end` marks the range's two
 *  ends; `center` the value a diverging map is centered on. */
export interface ColorbarTick {
  value: number;
  text: string;
  at: number;
  end?: "max" | "min";
  center?: boolean;
}

/** Where `value` sits on the ramp from `min` (0) to `max` (1): by its
 *  logarithm under log10, as the palette paints it. */
function rampPosition(value: number, s: ColorbarScale): number {
  if (s.log10) return (Math.log10(value) - Math.log10(s.min)) / (Math.log10(s.max) - Math.log10(s.min));
  return (value - s.min) / (s.max - s.min);
}

/** A power of ten, written exactly: `10 ** -3` is 0.0010000000000000002. */
function decade(k: number, m = 1): number {
  return Number(`${m}e${k}`);
}

/** Round values for a log10 bar from `min` to `max`, both positive: each power
 *  of ten inside it, every second or fifth one when there are more than
 *  `count`; 1, 2 and 5 times a power of ten when the range spans under three
 *  decades; and the linear nice values when even those give fewer than two. */
function logTicks(min: number, max: number, count: number): number[] {
  const lo = Math.log10(min);
  const hi = Math.log10(max);
  if (hi - lo >= 3) {
    const first = Math.ceil(lo - 1e-9);
    const last = Math.floor(hi + 1e-9);
    const stride = Math.max(1, Math.ceil((last - first + 1) / (count + 1)));
    const out: number[] = [];
    for (let k = first; k <= last; k++) if (k % stride === 0) out.push(decade(k));
    return out;
  }
  const out: number[] = [];
  for (let k = Math.floor(lo); k <= Math.ceil(hi); k++) {
    for (const m of [1, 2, 5]) {
      const v = decade(k, m);
      if (v >= min && v <= max) out.push(v);
    }
  }
  return out.length >= 2 ? out : niceTicks(min, max, count);
}

/** The values the color bar labels, top first: the range's two ends, written
 *  as the bar has always written them ({@link formatRangeEnd} with
 *  {@link rangeEndDecimals}), and round values between them (#1064): steps of
 *  1, 2, 2.5 or 5 times a power of ten ({@link niceTicks}), powers of ten
 *  under log10, and the center of a diverging map. A value between is written
 *  the way the ends are, with the decimals that keep it apart from its
 *  neighbors when four figures would not. A flat range is one value, said
 *  once, at the ramp's middle (#1677).
 *
 *  These are the candidates; {@link layoutColorbar} drops those a short bar
 *  has no room to keep apart. */
export function colorbarTicks(s: ColorbarScale, count = COLORBAR_TICK_STEPS): ColorbarTick[] {
  const { min, max, whole } = s;
  if (!(Number.isFinite(min) && Number.isFinite(max))) return [];
  const endDecimals = rangeEndDecimals(min, max);
  const maxText = formatRangeEnd(max, endDecimals, whole);
  const minText = formatRangeEnd(min, endDecimals, whole);
  // Ends that differ but read alike at every figure the bar can give are one
  // value to a reader, as a flat range is (#1677).
  if (!(max > min) || maxText === minText) return [{ value: max, text: maxText, at: 0.5, end: "max" }];
  const log = s.log10 && min > 0;
  const scale = { ...s, log10: log };
  const span = max - min;
  const inside = (v: number) => {
    const at = rampPosition(v, scale);
    return at > 1e-6 && at < 1 - 1e-6;
  };
  // A field of whole numbers (#1950) is ticked at whole numbers only: a step
  // under 1 keeps just its whole values, and a 2.5 step loses its halves.
  const values = (log ? logTicks(min, max, count) : niceTicks(min, max, count))
    .filter((v) => inside(v) && (!whole || Number.isInteger(v)));
  const center = s.center;
  const hasCenter = center != null && Number.isFinite(center) && inside(center);
  if (hasCenter && !values.some((v) => Math.abs(v - center) <= span * 1e-9)) values.push(center);
  values.sort((a, b) => b - a);
  // Written as the ends are; any two that read alike (a value and an end, or
  // two values) take the decimals that keep them all apart (#1459).
  const write = (decimals: number) => values.map((v) => formatRangeEnd(v, decimals, whole));
  let texts = write(endDecimals);
  const apart = (t: string[]) => new Set([maxText, ...t, minText]).size === t.length + 2;
  if (!apart(texts)) {
    const more = axisDecimals([min, max, ...values], null, null);
    if (more > endDecimals) texts = write(more);
  }
  const ticks: ColorbarTick[] = [{ value: max, text: maxText, at: 1, end: "max" }];
  const seen = new Set([maxText, minText]);
  values.forEach((v, i) => {
    // A value still written like another is left out rather than said twice.
    // `i` indexes `texts`, which is `values` written.
    // eslint-disable-next-line security/detect-object-injection
    const text = texts[i];
    if (seen.has(text)) return;
    seen.add(text);
    const tick: ColorbarTick = { value: v, text, at: rampPosition(v, scale) };
    if (hasCenter && Math.abs(v - (center as number)) <= span * 1e-9) tick.center = true;
    ticks.push(tick);
  });
  ticks.push({ value: min, text: minText, at: 0, end: "min" });
  return ticks;
}

/** The two lines the bar's caption holds (#1064): the field's own units, and
 *  the colormap's name with why the map is in it (#1972) and how it is
 *  applied. Units are the field's as its file states them, until display
 *  units exist (#249). */
export function colorbarCaption(parts: {
  units: string;
  colormap: string;
  note: string | null;
  reversed: boolean;
  log: boolean;
}): { units: string; name: string } {
  const how = [parts.note || "", parts.reversed ? "reversed" : "", parts.log ? "log₁₀" : ""].filter((s) => !!s);
  const name = parts.colormap ? parts.colormap + (how.length ? ` (${how.join(", ")})` : "") : how.join(", ");
  return { units: parts.units.trim(), name };
}

/** What the bar shows besides its ticks: the colormap's stops, bottom first,
 *  whether cells were painted past either end (they take the end's color,
 *  `ColorRange.below` and `above`), whether pixels of the map show no
 *  data (`RenderedGrid.maskedPixels`), and the caption.
 *
 *  `kind` is the seam for a classed palette (#1748): `continuous` is the
 *  only kind a 0.7.0 palette has, and paints one smooth ramp. A classed one
 *  would paint a block per class and tick the class edges. */
export interface ColorbarSpec {
  kind: "continuous";
  scale: ColorbarScale;
  stops: readonly string[];
  above: boolean;
  below: boolean;
  noData: boolean;
  /** Whether some of the no-data pixels have a value at or below zero under
   *  log10 (`RenderedGrid.nonPositivePixels`): the swatch's label says so. */
  nonPositive: boolean;
  units: string;
  name: string;
}

/** The words of the no-data swatch's label. */
export const NO_DATA_LABEL = "No data";

/** The swatch's label when, under log10, some of the pixels it stands for
 *  have a value at or below zero, which has no logarithm: zero rainfall is
 *  not missing, and the label does not say it is (#1064). */
export const NO_DATA_OR_NON_POSITIVE_LABEL = "No data or ≤ 0";

/** The label of `spec`'s no-data swatch. */
function noDataLabel(spec: ColorbarSpec): string {
  return spec.nonPositive ? NO_DATA_OR_NON_POSITIVE_LABEL : NO_DATA_LABEL;
}

/** What a screen reader is told of the triangles past the ramp's ends, which
 *  carry no words on the bar. */
export const COLORBAR_ABOVE_TEXT = "Values above the range are drawn in the top color";
export const COLORBAR_BELOW_TEXT = "Values below the range are drawn in the bottom color";

/** A box in the bar's own pixels, from its top left. */
export interface ColorbarBox {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** Where everything of one bar goes, in its own pixels from its top left, for
 *  a bar `height` tall: what {@link paintColorbar} draws and what the page
 *  lays its text over. */
export interface ColorbarLayout {
  width: number;
  height: number;
  fontPx: number;
  /** One line of label text. */
  lineH: number;
  /** The bar's frame: the ramp, and the triangles past its ends. */
  bar: ColorbarBox;
  /** The ramp's top and bottom, where the range's max and min sit. */
  ramp: { top: number; bottom: number };
  /** The triangle above the ramp when cells were painted above the range,
   *  below it when below; `null` for none. Each spans `[top, bottom]`. */
  above: { top: number; bottom: number } | null;
  below: { top: number; bottom: number } | null;
  /** Where the tick marks start and end, and where the labels start. */
  tickX: [number, number];
  labelX: number;
  /** Every tick kept, top first: its line's `y`, and its label's top. */
  ticks: Array<ColorbarTick & { y: number; top: number }>;
  /** The no-data swatch and its label's top, `null` when the field has no
   *  cell without a value. */
  swatch: (ColorbarBox & { top: number; text: string }) | null;
  /** The caption, written up the bar (rotated a quarter turn), centered on
   *  the column: `x` is its line's left edge. Each line is as fitted to the
   *  bar's height, `…` where it was cut; `null` for no caption. */
  caption: { x: number; units: string; name: string; full: { units: string; name: string } } | null;
}

/** How wide `text` is drawn, in the font the bar is drawn in. */
export type MeasureText = (text: string) => number;

/** The bar's sizes for a font of `fontPx` pixels: a 1.2-line label, and a
 *  bar about as wide as one, so the column with its caption is little wider
 *  than the bar and labels it replaced (#1064): every pixel it takes is one
 *  the map beside it gives up. */
function metrics(fontPx: number) {
  const lineH = Math.round(fontPx * 1.2);
  return {
    lineH,
    barW: Math.round(fontPx * 1.3),
    tick: Math.max(3, Math.round(fontPx * 0.3)),
    labelGap: Math.max(2, Math.round(fontPx * 0.25)),
    swatchGap: Math.max(4, Math.round(fontPx * 0.5)),
    captionGap: Math.max(3, Math.round(fontPx * 0.35)),
  };
}

/** The least height a bar needs to keep three labels apart, and the no-data
 *  swatch's row under them when it has one: what an exported PNG's column is
 *  laid out at, at least (#1842). 39 px at the PNG's 11 px. */
export function colorbarLeastHeight(fontPx: number, noData: boolean): number {
  const m = metrics(fontPx);
  return 3 * m.lineH + (noData ? m.lineH + m.swatchGap : 0);
}

/** `text`, cut at its end with `…` to fit `room`, or `""` when not even that
 *  fits. */
function fitText(text: string, room: number, measure: MeasureText): string {
  if (!text || measure(text) <= room) return text;
  let lo = 0;
  let hi = text.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    if (measure(text.slice(0, mid).trimEnd() + "…") <= room) lo = mid;
    else hi = mid - 1;
  }
  return lo > 0 ? text.slice(0, lo).trimEnd() + "…" : "";
}

/** The least gap between two of the bar's labels, in pixels. */
const LABEL_GAP = 2;

/** The separator between the caption's units and the colormap's name. */
export const CAPTION_SEPARATOR = "  ·  ";

/** Lay the bar out `height` pixels tall in a font of `fontPx` pixels.
 *
 *  The bar runs the column's height, less the no-data swatch's row under it
 *  when the field has cells with no value. Cells painted past an end take the
 *  end's color, and a triangle in that color stands past that end of the
 *  ramp (matplotlib's `extend`), so the ramp is shorter by it. The ticks are
 *  placed on the ramp, and their labels beside it are kept apart by
 *  {@link layoutAxisLabels}, the rule the axis rails use (#1043): the ends
 *  first, the center of a diverging map next, then the rest, top down; a
 *  label that would come within 2 px of one kept is dropped with its tick.
 *  The max label is never dropped, and on a bar shorter than one line it is
 *  the only one, at the top (#1418).
 *
 *  The width is the same for every height: the label column is as wide as
 *  the widest label any height could keep, so a map resized beside it does
 *  not resize the bar's column, which would resize the map again.
 *
 *  `only`, when given, are the values a bar may tick between its ends: an
 *  exported PNG passes the ticks the bar on screen kept, so it ticks what
 *  the screen does, and fewer only when it is too short for them. */
export function layoutColorbar(
  spec: ColorbarSpec,
  height: number,
  fontPx: number,
  measure: MeasureText,
  only?: ReadonlyArray<number>,
): ColorbarLayout {
  const m = metrics(fontPx);
  const h = Math.max(0, height);
  const candidates = colorbarTicks(spec.scale);
  // The swatch takes a row under the bar, and only when a line of ramp is
  // left above it, so on a short bar it never runs into the ramp or the
  // max label; a bar too short for both draws no swatch.
  const swatchRow = spec.noData ? m.lineH + m.swatchGap : 0;
  const hasSwatch = spec.noData && h - swatchRow >= m.lineH;
  const barBottom = Math.max(0, h - (hasSwatch ? swatchRow : 0));
  const triH = Math.max(0, Math.min(Math.round(m.barW * 0.8), Math.floor(barBottom / 4)));
  const rampTop = spec.above ? triH : 0;
  const rampBottom = barBottom - (spec.below ? triH : 0);
  const yOf = (at: number) => rampBottom - at * (rampBottom - rampTop);
  const tickX: [number, number] = [m.barW, m.barW + m.tick];
  const labelX = m.barW + m.tick + m.labelGap;
  // Placed in the order the rule keeps them: the ends, then the center.
  const order = only ? candidates.filter((t) => t.end || only.includes(t.value)) : candidates.slice();
  const centerAt = order.findIndex((t) => t.center);
  if (centerAt > 0) order.splice(1, 0, order.splice(centerAt, 1)[0]);
  if (order.length > 1) {
    // The min is last, so it is placed second.
    const minAt = order.findIndex((t) => t.end === "min");
    order.push(order.splice(minAt, 1)[0]);
  }
  const starts = layoutAxisLabels(order.map((t) => ({ center: yOf(t.at), size: m.lineH })), 0, barBottom, LABEL_GAP);
  // `starts` has one entry per label of `order`, in its order.
  // eslint-disable-next-line security/detect-object-injection
  let kept = order.map((t, i) => ({ t, top: starts[i] as number | null }));
  if (kept.length > 0 && kept[0].top === null) {
    // Too short for one line: the max alone, at the top (#1418).
    kept = [{ t: kept[0].t, top: 0 }];
  }
  const ticks = kept
    .filter((k): k is { t: ColorbarTick; top: number } => k.top !== null)
    .map((k) => ({ ...k.t, y: yOf(k.t.at), top: k.top }))
    .sort((a, b) => a.y - b.y || a.top - b.top);
  const labelW = Math.max(
    0,
    ...candidates.map((t) => Math.ceil(measure(t.text))),
    spec.noData ? Math.ceil(measure(noDataLabel(spec))) : 0,
  );
  const swatch = hasSwatch
    ? {
        x: 0,
        y: h - m.lineH,
        w: m.barW,
        h: m.lineH,
        top: h - m.lineH,
        text: noDataLabel(spec),
      }
    : null;
  let width = labelX + labelW;
  let caption: ColorbarLayout["caption"] = null;
  if (spec.units || spec.name) {
    // Up the bar: units first, then the colormap, cut to the bar's height.
    const room = h;
    const units = fitText(spec.units, room, measure);
    const left = room - (units ? measure(units + CAPTION_SEPARATOR) : 0);
    const name = units === spec.units ? fitText(spec.name, left, measure) : "";
    const x = width + m.captionGap;
    caption = { x, units, name, full: { units: spec.units, name: spec.name } };
    width = x + m.lineH;
  }
  return {
    width: Math.ceil(width),
    height: h,
    fontPx,
    lineH: m.lineH,
    bar: { x: 0, y: 0, w: m.barW, h: barBottom },
    ramp: { top: rampTop, bottom: rampBottom },
    above: spec.above ? { top: 0, bottom: rampTop } : null,
    below: spec.below ? { top: rampBottom, bottom: barBottom } : null,
    tickX,
    labelX,
    ticks,
    swatch,
    caption,
  };
}

/** The tallest column {@link colorbarExportHeight} asks for, the most an
 *  export draws on a side (as `exportMapScale` holds it). */
export const COLORBAR_EXPORT_MOST_HEIGHT = 4096;

/** How far from either end of the ramp, as a share of it, a round value an
 *  exported bar is sized for sits at least (#2675). */
export const COLORBAR_EXPORT_END_GAP = 0.15;

/** How far apart, as a share of the ramp, the round values an exported bar is
 *  sized for are at least (#2675). Round values a fifth of the range apart,
 *  give or take a factor of two (`niceTicks`), are 0.1 to 0.4 apart, so what
 *  this and {@link COLORBAR_EXPORT_END_GAP} leave out is a value by an end
 *  (310 on a bar to 311.1) or a diverging center beside a round value. */
export const COLORBAR_EXPORT_TICK_GAP = 0.1;

/** The values an exported bar always has room for (#2675), top first: the
 *  range's two ends, then, in the order {@link layoutColorbar} places them
 *  (a diverging map's center first, then the rest top down), each candidate
 *  of {@link colorbarTicks} at least {@link COLORBAR_EXPORT_END_GAP} of the
 *  ramp from both ends and {@link COLORBAR_EXPORT_TICK_GAP} from every value
 *  already chosen. A bar {@link colorbarExportHeight} tall keeps every one
 *  that it is asked to tick. Export PNG does not call it: it states the rule
 *  that height guarantees, and the tests hold the height to it. */
export function colorbarExportTicks(scale: ColorbarScale): number[] {
  const all = colorbarTicks(scale);
  const eps = 1e-9;
  const chosen = all.filter((t) => t.end);
  const rest = all.filter((t) => !t.end && t.at >= COLORBAR_EXPORT_END_GAP - eps && t.at <= 1 - COLORBAR_EXPORT_END_GAP + eps);
  const order = [...rest.filter((t) => t.center), ...rest.filter((t) => !t.center)];
  for (const t of order) {
    // No tolerance here: the ramp gives exactly a label and its gap at the
    // tick gap, so a pair a hair closer would not fit. The end gap has room
    // to spare (a 143 px ramp would do), so it takes a rounding error.
    if (chosen.every((c) => c.end || Math.abs(c.at - t.at) >= COLORBAR_EXPORT_TICK_GAP)) chosen.push(t);
  }
  return chosen.sort((a, b) => b.at - a.at).map((t) => t.value);
}

/** The least height an exported PNG lays its bar out at (#2675). It depends
 *  on the font, the caption, and whether the bar has a no-data swatch, never
 *  on the field's values, its triangles or the bar on screen, so a field
 *  exports at one height whatever the panel's size, and its steps share it
 *  unless one has a swatch another lacks. It is the more of:
 *
 *  - the whole caption, the units and the colormap's name, uncut;
 *  - a ramp long enough that a label {@link COLORBAR_EXPORT_END_GAP} of it
 *    from an end clears the end's label, pushed in half a line to stay in
 *    the column, and labels {@link COLORBAR_EXPORT_TICK_GAP} of it apart
 *    clear each other, with room for a triangle at each end whether the bar
 *    has one or not (so a step past a fixed range is as tall as one inside
 *    it), and the swatch's row when it has one. So
 *    every value of {@link colorbarExportTicks} the bar is asked to tick is
 *    kept: 150 px of ramp, a 172 px bar, at 11 px. That is always more than
 *    {@link colorbarLeastHeight}, the three labels #1842 holds a column to.
 *
 *  An export draws the raster at its own size, and a bar laid out at a small
 *  grid's height (a 16 x 31 grid gave a 39 px column) kept only the range's
 *  two ends and cut the colormap's name off the caption. The column grows to
 *  this height instead, as it does for three labels, and the raster stays at
 *  one PNG pixel per cell. The PNG then ticks what the screen kept, less any
 *  that do not fit (`layoutColorbar`'s `only`).
 *
 *  Held to {@link COLORBAR_EXPORT_MOST_HEIGHT}: a caption longer than that is
 *  cut, as the bar always cuts one. */
export function colorbarExportHeight(spec: ColorbarSpec, fontPx: number, measure: MeasureText): number {
  const m = metrics(fontPx);
  let h = 0;
  // The caption's room is the bar's height: the units, then the separator,
  // then the name, as layoutColorbar fits them.
  if (spec.units && spec.name) h = Math.max(h, Math.ceil(measure(spec.units + CAPTION_SEPARATOR) + measure(spec.name)));
  else if (spec.units || spec.name) h = Math.max(h, Math.ceil(measure(spec.units || spec.name)));
  // Labels a tick gap apart clear each other. A label an end gap from an
  // end clears the end's label, which is pushed in half a line to stay in
  // the column, once the ramp is (1.5 lines + gap) / end gap long; at 0.15
  // and 0.1 that is always the shorter of the two.
  const ramp = Math.ceil((m.lineH + LABEL_GAP) / COLORBAR_EXPORT_TICK_GAP);
  // A triangle is this tall on a bar at least four of it tall, as this is.
  // Room for both is kept even when the bar has neither, so the height does
  // not follow them; without them the ramp is longer by it.
  const tri = Math.round(m.barW * 0.8);
  const bar = ramp + 2 * tri + (spec.noData ? m.lineH + m.swatchGap : 0);
  return Math.min(Math.max(h, bar), COLORBAR_EXPORT_MOST_HEIGHT);
}

/** The colors and font a bar is drawn in: on screen the theme's, in a PNG
 *  dark text on its white page. `text` writes the labels and draws the
 *  frame and the tick marks, which WCAG 1.4.11 holds to 3:1 against the
 *  background (the ramp is exempt); `muted` writes the colormap's name;
 *  `noData` is what a cell with no value shows on the map, which the
 *  swatch is filled with under a hatch of `hatch`. */
export interface ColorbarStyle {
  font: string;
  text: string;
  muted: string;
  noData: string;
  hatch: string;
  /** A ring drawn round each label in this color, so dark text reads on
   *  whatever a transparent PNG is laid over (#1062). None on screen. */
  halo?: string;
}

/** Write `text` at `(x, y)` in the context's fill, ringed in `halo` first
 *  when one is given. */
export function haloText(ctx: CanvasRenderingContext2D, text: string, x: number, y: number, halo: string | undefined): void {
  if (halo) {
    ctx.save();
    ctx.strokeStyle = halo;
    ctx.lineWidth = 3;
    ctx.lineJoin = "round";
    ctx.strokeText(text, x, y);
    ctx.restore();
  }
  ctx.fillText(text, x, y);
}

/** Draw `layout` of `spec` onto `ctx` with its top left at `(x0, y0)`: the
 *  one paint the screen's bar and the PNG's share (#1064). */
export function paintColorbar(
  ctx: CanvasRenderingContext2D,
  layout: ColorbarLayout,
  spec: ColorbarSpec,
  style: ColorbarStyle,
  x0: number,
  y0: number,
): void {
  const { bar, ramp } = layout;
  const x = x0 + bar.x;
  const stops = spec.stops.length ? spec.stops : ["#000000"];
  ctx.save();
  // The ramp. A classed palette (#1748) would fill a block per class here.
  if (ramp.bottom > ramp.top) {
    const grad = ctx.createLinearGradient(0, y0 + ramp.bottom, 0, y0 + ramp.top);
    stops.forEach((c, i) => grad.addColorStop(stops.length > 1 ? i / (stops.length - 1) : 0, c));
    ctx.fillStyle = grad;
    ctx.fillRect(x, y0 + ramp.top, bar.w, ramp.bottom - ramp.top);
  }
  // Past an end, a triangle in that end's color.
  const outline: Array<[number, number]> = [];
  if (layout.above && layout.above.bottom > layout.above.top) {
    ctx.fillStyle = stops[stops.length - 1];
    ctx.beginPath();
    ctx.moveTo(x, y0 + layout.above.bottom);
    ctx.lineTo(x + bar.w / 2, y0 + layout.above.top);
    ctx.lineTo(x + bar.w, y0 + layout.above.bottom);
    ctx.closePath();
    ctx.fill();
    outline.push([x, y0 + layout.above.bottom], [x + bar.w / 2, y0 + layout.above.top], [x + bar.w, y0 + layout.above.bottom]);
  } else {
    outline.push([x, y0 + ramp.top], [x + bar.w, y0 + ramp.top]);
  }
  if (layout.below && layout.below.bottom > layout.below.top) {
    ctx.fillStyle = stops[0];
    ctx.beginPath();
    ctx.moveTo(x, y0 + layout.below.top);
    ctx.lineTo(x + bar.w / 2, y0 + layout.below.bottom);
    ctx.lineTo(x + bar.w, y0 + layout.below.top);
    ctx.closePath();
    ctx.fill();
    outline.push([x + bar.w, y0 + layout.below.top], [x + bar.w / 2, y0 + layout.below.bottom], [x, y0 + layout.below.top]);
  } else {
    outline.push([x + bar.w, y0 + ramp.bottom], [x, y0 + ramp.bottom]);
  }
  // The frame, on the half pixel so a 1 px line is one pixel wide.
  ctx.strokeStyle = style.text;
  ctx.lineWidth = 1;
  ctx.lineJoin = "miter";
  ctx.beginPath();
  outline.forEach(([px, py], i) => {
    const sx = Math.round(px) + (px >= x + bar.w ? -0.5 : 0.5);
    const sy = Math.round(py) + (i === 0 || py <= y0 + ramp.top ? 0.5 : -0.5);
    if (i === 0) ctx.moveTo(sx, sy);
    else ctx.lineTo(sx, sy);
  });
  ctx.closePath();
  ctx.stroke();
  // Tick marks and labels.
  ctx.fillStyle = style.text;
  ctx.font = style.font;
  ctx.textAlign = "left";
  ctx.textBaseline = "middle";
  ctx.beginPath();
  for (const t of layout.ticks) {
    const ty = Math.min(Math.max(Math.round(y0 + t.y) + 0.5, y0 + ramp.top + 0.5), y0 + ramp.bottom - 0.5);
    ctx.moveTo(x0 + layout.tickX[0], ty);
    ctx.lineTo(x0 + layout.tickX[1], ty);
  }
  ctx.stroke();
  for (const t of layout.ticks) haloText(ctx, t.text, x0 + layout.labelX, y0 + t.top + layout.lineH / 2, style.halo);
  // The no-data swatch: what a cell with no value shows, hatched, framed.
  const sw = layout.swatch;
  if (sw) {
    const sx = x0 + sw.x;
    const sy = y0 + sw.y;
    ctx.fillStyle = style.noData;
    ctx.fillRect(sx, sy, sw.w, sw.h);
    ctx.save();
    ctx.beginPath();
    ctx.rect(sx, sy, sw.w, sw.h);
    ctx.clip();
    ctx.strokeStyle = style.hatch;
    ctx.beginPath();
    const step = Math.max(4, Math.round(layout.fontPx * 0.45));
    for (let d = -sw.h; d < sw.w; d += step) {
      ctx.moveTo(sx + d, sy + sw.h);
      ctx.lineTo(sx + d + sw.h, sy);
    }
    ctx.stroke();
    ctx.restore();
    ctx.strokeStyle = style.text;
    ctx.strokeRect(Math.round(sx) + 0.5, Math.round(sy) + 0.5, Math.round(sw.w) - 1, Math.round(sw.h) - 1);
    ctx.fillStyle = style.text;
    haloText(ctx, sw.text, x0 + layout.labelX, sy + sw.h / 2, style.halo);
  }
  // The caption, up the bar and centered on it.
  const cap = layout.caption;
  if (cap && (cap.units || cap.name)) {
    const sep = cap.units && cap.name ? CAPTION_SEPARATOR : "";
    const uw = ctx.measureText(cap.units + sep).width;
    const total = uw + (cap.name ? ctx.measureText(cap.name).width : 0);
    ctx.translate(x0 + cap.x + layout.lineH / 2, y0 + layout.height / 2);
    ctx.rotate(-Math.PI / 2);
    ctx.textAlign = "left";
    ctx.textBaseline = "middle";
    if (cap.units) {
      ctx.fillStyle = style.text;
      haloText(ctx, cap.units + sep, -total / 2, 0, style.halo);
    }
    if (cap.name) {
      ctx.fillStyle = style.muted;
      haloText(ctx, cap.name, -total / 2 + uw, 0, style.halo);
    }
  }
  ctx.restore();
}

/** What a drawn bar says, as plain data (#1064): its ticks top first, each
 *  with where it sits on the ramp, 0 at the bottom and 1 at the top; whether
 *  it marks values past either end; whether it has a no-data swatch; and its
 *  caption as drawn. The screen's bar and the PNG's write the same record for
 *  the same view; the page keeps the screen's on the bar for a reader of the
 *  page, which a screen reader's description can be built from (#1059). */
export interface ColorbarRecord {
  /** `center` marks the value a diverging map is centered on. */
  ticks: Array<{ value: number; text: string; at: number; center?: true }>;
  above: boolean;
  below: boolean;
  noData: boolean;
  /** The swatch's label, `""` with no swatch. */
  noDataLabel: string;
  units: string;
  name: string;
}

export function colorbarRecord(layout: ColorbarLayout): ColorbarRecord {
  return {
    ticks: layout.ticks.map((t) => (t.center ? { value: t.value, text: t.text, at: t.at, center: true } : { value: t.value, text: t.text, at: t.at })),
    above: layout.above !== null,
    below: layout.below !== null,
    noData: layout.swatch !== null,
    noDataLabel: layout.swatch ? layout.swatch.text : "",
    units: layout.caption ? layout.caption.full.units : "",
    name: layout.caption ? layout.caption.full.name : "",
  };
}
