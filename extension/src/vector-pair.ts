// The u/v pair the Vectors row starts on (#1843, #1048, #2251): the search
// and how it ranks a field. Apart from the provider so a unit test can run it
// without VS Code.

import type { MessageListing, VariableInfo, VectorMismatch } from "./api.generated";
import type { Handle } from "./native";
import { messageLevel, type VectorLevel } from "./vector-level";

/** How many pairs the last part of {@link defaultVectorPair}'s search, every
 *  ordered pair, asks Rust about before it stops looking. A file of hundreds
 *  of messages on one grid and no u/v pair among them would otherwise ask
 *  about every ordered pair each time the page is written. */
export const VECTOR_PAIR_SEARCH = 4096;

/** How far apart in file order {@link defaultVectorPair} first looks for a
 *  field's partner. GRIB files put a v right after its u (GFS, HRRR, ECMWF),
 *  so a pair is found in one pass over a file of any size. */
export const VECTOR_PAIR_NEIGHBORS = 4;

/** What {@link defaultVectorPair} found: the pair, if any, and whether it
 *  stopped at {@link VECTOR_PAIR_SEARCH} before it had asked about every
 *  pair, which the Vectors row says (#1048). */
export interface VectorPairSearch {
  pair?: { u: number; v: number };
  capped: boolean;
}

/** What {@link defaultVectorPair} ranks a field by (#2251). `wind` is whether
 *  it is a wind ({@link isWind}). `validAt` is when it is
 *  valid, in milliseconds since 1970: its instant, or the end of the window
 *  a statistic covers; `null` when the field does not say. `level` is
 *  `null` for a field whose level is not read here (a NetCDF or Zarr
 *  variable, held at the map's slice). */
export interface VectorCandidate {
  wind: boolean;
  validAt: number | null;
  level: VectorLevel | null;
}

/** Whether a field named `name` in `units` is a wind (#2251), so the
 *  Vectors row prefers a pair of them to other u/v pairs, such as the
 *  momentum flux (`Momentum flux, u-component`, N m⁻²) GFS writes beside its
 *  winds. Rust reads two names as a u/v pair by their direction words
 *  (`fieldglass_core::vector_pair`); this reads the same name, a GRIB
 *  parameter's table name or a CF `standard_name`, for the word `wind`, and
 *  its units for a speed, so a wind stress or a wind tendency is not one.
 *  Units left unstated do not count against it. A wind speed is a wind too,
 *  and no component, so Rust pairs it with nothing. */
export function isWind(name: string | null | undefined, units: string | null | undefined): boolean {
  if (!name) return false;
  const words = name.toLowerCase().split(/[^\p{L}\p{N}]+/u);
  if (!words.includes("wind")) return false;
  return units == null || units.trim() === "" || isSpeedUnit(units);
}

/** Whether `units` is a speed, in any of the spellings GRIB tables and CF
 *  files use: `m/s`, `m s-1`, `m s**-1`, `m s⁻¹`, `km/h`, `knots`. */
function isSpeedUnit(units: string): boolean {
  const u = units
    .toLowerCase()
    .replace(/[\s.·]/g, "")
    .replace(/\*\*|\^/g, "")
    .replace(/⁻¹/g, "-1");
  return /^(m|km|cm|mm|ft|mi)(\/s|s-1|\/h|h-1|\/hr|hr-1)$/.test(u) || /^(knots?|kts?|kn|mph)$/.test(u);
}

/** Seconds in a GRIB2 forecast time unit (Code Table 4.4) or a GRIB1 one
 *  (Code Table 4), by code: the units of a fixed length. */
const GRIB2_TIME_UNIT_SECONDS: Record<number, number> = { 0: 60, 1: 3600, 2: 86400, 10: 10800, 11: 21600, 12: 43200, 13: 1 };
const GRIB1_TIME_UNIT_SECONDS: Record<number, number> = { 0: 60, 1: 3600, 2: 86400, 10: 10800, 11: 21600, 12: 43200, 254: 1 };

/** When message `m` is valid, in milliseconds since 1970 (#2251): the end of
 *  the window a statistic covers, else its reference time plus its lead.
 *  `null` when it does not say. */
function messageValidAt(m: Pick<MessageListing, "referenceTime" | "forecastHours" | "fingerprint">): number | null {
  const reference = Date.parse(m.referenceTime);
  if (Number.isNaN(reference)) return null;
  const fp = m.fingerprint;
  const lead = (value: number | null, seconds: number | undefined): number | null =>
    value != null && seconds !== undefined ? reference + value * seconds * 1000 : null;
  const hours = m.forecastHours != null ? reference + m.forecastHours * 3_600_000 : null;
  if (fp.edition === "grib2") {
    // An end that does not parse (one coded missing) falls back to the
    // forecast time, as a field at an instant has.
    const end = fp.rangeEnd != null ? Date.parse(fp.rangeEnd) : NaN;
    if (!Number.isNaN(end)) return end;
    return fp.forecastTimeUnit != null
      ? (lead(fp.forecastTime, GRIB2_TIME_UNIT_SECONDS[fp.forecastTimeUnit]) ?? hours)
      : hours;
  }
  const unit = GRIB1_TIME_UNIT_SECONDS[fp.timeUnit];
  // A product over P1 to P2 (Code Table 5: 2 to 5) is valid at P2's end.
  if (fp.timeRange >= 2 && fp.timeRange <= 5) return lead(fp.p2, unit) ?? hours;
  if (fp.timeRange === 0 || fp.timeRange === 1) return lead(fp.p1, unit) ?? hours;
  return hours;
}

/** {@link VectorCandidate} for a GRIB message. */
export function messageCandidate(
  m: Pick<MessageListing, "parameter" | "units" | "referenceTime" | "forecastHours" | "fingerprint" | "levelCoordinate" | "originatingCentreCode">,
): VectorCandidate {
  return { wind: isWind(m.parameter, m.units), validAt: messageValidAt(m), level: messageLevel(m) };
}

/** {@link VectorCandidate} for a NetCDF or Zarr variable: whether its CF
 *  `standard_name` names a wind. Its time and level are the map's slice. */
export function variableCandidate(v: Pick<VariableInfo, "standardName" | "units">): VectorCandidate {
  return { wind: isWind(v.standardName, v.units), validAt: null, level: null };
}

/** Whether a map at `level` is at the ground for {@link defaultVectorPair}:
 *  the ground or water surface, mean sea level, or 10 m above ground or
 *  less, such as a 2 m temperature. */
function atGround(level: VectorLevel | null): boolean {
  return level !== null && (level.kind === "ground" || (level.kind === "height" && level.value !== null && level.value <= 10));
}

/** Where a field at `level` ranks among the heights above ground: 10 m first,
 *  then the lowest. */
function heightRank(level: VectorLevel): [number, number] {
  return [level.value === 10 ? 0 : 1, level.value!];
}

/** Whether rank `a` comes before rank `b`, element by element. */
function ranksBefore(a: readonly number[], b: readonly number[]): boolean {
  const [x, ...restA] = a;
  const [y, ...restB] = b;
  if (x === undefined || y === undefined) return false;
  return x !== y ? x < y : ranksBefore(restA, restB);
}

/** The u/v pair the Vectors row starts on for the map of `shown` (#1843,
 *  #1048): two of `fields` whose parameters Rust reads as a u and its v in
 *  that order (`vectorPairing` is `recognized`), on `shown`'s grid, and at the
 *  same level, time, run, ensemble member and kind of ensemble field
 *  (`vectorMismatch` says nothing). `onGridOf` says which fields share a
 *  grid: a message's listed grid, or for a variable whether it is held on the
 *  map's slice. `candidate` says what a field is ranked by.
 *
 *  Looked for in this order, the first two passes in time linear in the file:
 *  `shown` as the u against every other field, then as the v, as the arrows'
 *  u was always the map's own before it could be picked. When `shown` is
 *  neither (#2198), the search runs over the winds ({@link isWind}) first,
 *  and over every field only when it finds no wind pair (#2251), so a wind
 *  at another time beats a momentum flux at the map's. Each of the two runs
 *  these steps, and the first step that finds a pair wins. The run over the
 *  winds asks at most half of `budget` in all, so the run over every field
 *  keeps the rest:
 *
 *  1. each field against the {@link VECTOR_PAIR_NEIGHBORS} after it in file
 *     order, which is where a GRIB file puts a v, among the fields at the
 *     map's time, run, member and level;
 *  2. the same among the fields at its time, run and member;
 *  3. every ordered pair of those (the level's first), which asks at most
 *     half of `budget`, so that a large file's search still reaches step 4;
 *  4. a pair at another time than the map's, which the Vectors row says
 *     beside it (a map of a statistic over a window, such as a 0-3h maximum,
 *     has no wind at its time): the neighbors among all the fields, then
 *     every other ordered pair, which stops after the rest of `budget` asks
 *     and says so in `capped`.
 *
 *  Within a step the pairs are ranked (#2251), and file order only breaks a
 *  tie. The rank, first to last:
 *
 *  - the map's ensemble member and kind of ensemble field before another's;
 *  - the map's valid time first (for a statistic over a window, the window's
 *    end, so winds at +24h beside an 18-24h maximum), then the nearest valid
 *    time, the earlier of two as near; a field that states no time last. A
 *    map that states no time (a NetCDF or Zarr slice) ranks none first;
 *  - the map's level first. A map at the ground (the surface, mean sea level,
 *    or 10 m above ground or less, such as a 2 m temperature) then takes 10 m
 *    above ground, then the lowest height above ground. Any other map takes
 *    the nearest level of its own type (850 hPa beside 700 hPa before 500
 *    hPa), then 10 m and the lowest height as a map at the ground does. Any
 *    other level comes last.
 *
 *  A neighbor step asks about every neighbor pair that could rank above the
 *  best it has, and stops early only at a pair nothing can beat; the
 *  every-pair steps ask about the fields in rank order and take the first
 *  pair, except that step 4 asks about the fields at the map's time last,
 *  as step 3 has asked about them. No pair (`pair` left out) when there is none, when the search
 *  stopped, or when the handle cannot say; the row then starts on `shown` and
 *  another field. */
export function defaultVectorPair<F extends { index: number }>(
  handle: Pick<Handle, "vectorPairing" | "vectorMismatch">,
  shown: F,
  fields: F[],
  onGridOf: (f: F) => boolean,
  candidate: (f: F) => VectorCandidate,
  budget = VECTOR_PAIR_SEARCH,
): VectorPairSearch {
  const onGrid = fields.filter((f) => f.index !== shown.index && onGridOf(f));
  const tried = new Set<string>();
  const pairs = (u: F, v: F): boolean => {
    const key = `${u.index} ${v.index}`;
    if (u.index === v.index || tried.has(key)) return false;
    tried.add(key);
    if (handle.vectorPairing(u.index, v.index) !== "recognized") return false;
    const mismatch: VectorMismatch = handle.vectorMismatch(u.index, v.index);
    return Object.values(mismatch).every((said) => said == null);
  };
  const found = (u: F, v: F): VectorPairSearch => ({ pair: { u: u.index, v: v.index }, capped: false });
  try {
    // A pair with the map as one of the two agrees with the map already.
    for (const v of onGrid) if (pairs(shown, v)) return found(shown, v);
    for (const u of onGrid) if (pairs(u, shown)) return found(u, shown);
    // Otherwise the pair is on the map's time, run and member (#2198), and
    // among those at the map's level when the file has one.
    const moment: F[] = [];
    const level: F[] = [];
    const map = candidate(shown);
    const ground = atGround(map.level);
    // Each field's rank against the map (#2251), as the doc above states it:
    // product, time (three), level (three).
    const ranks = new Map<number, number[]>();
    const winds = new Set<number>();
    for (const f of onGrid) {
      const c = candidate(f);
      if (c.wind) winds.add(f.index);
      let m: VectorMismatch | null;
      try {
        m = handle.vectorMismatch(shown.index, f.index);
      } catch {
        // A field it cannot compare with the map is not at the map's time.
        m = null;
      }
      const product = m === null || m.ensemble != null || m.derivedForecast != null ? 1 : 0;
      let time: number[];
      if (map.validAt === null) time = [0, 0, 0];
      else if (c.validAt === null) time = [2, 0, 0];
      else {
        const apart = c.validAt - map.validAt;
        time = apart === 0 ? [0, 0, 0] : [1, Math.abs(apart), apart > 0 ? 1 : 0];
      }
      let at: number[];
      const cl = c.level;
      if (m !== null && m.level == null) at = [0, 0, 0];
      else if (cl?.kind === "height" && cl.value !== null && ground) at = [1, ...heightRank(cl)];
      else if (
        !ground && cl !== null && map.level !== null && cl.type === map.level.type &&
        cl.value !== null && map.level.value !== null
      ) at = [1, Math.abs(cl.value - map.level.value), 0];
      else if (cl?.kind === "height" && cl.value !== null) at = [2, ...heightRank(cl)];
      else at = [3, 0, 0];
      ranks.set(f.index, [product, ...time, ...at]);
      if (m === null) continue;
      const { level: apart, ...rest } = m;
      if (!Object.values(rest).every((said) => said == null)) continue;
      moment.push(f);
      if (apart == null) level.push(f);
    }
    const rankOf = (f: F): number[] => ranks.get(f.index)!;
    // A rank nothing beats: the map's member, time and level.
    const best = [0, 0, 0, 0, 0, 0, 0];
    // Each field against the few after it, in file order: every pair that
    // could rank above the best so far, stopping early at one nothing beats.
    const neighbors = (tier: F[]): VectorPairSearch | undefined => {
      let top: { u: F; v: F; rank: number[] } | undefined;
      for (const [i, a] of tier.entries()) {
        for (const b of tier.slice(i + 1, i + 1 + VECTOR_PAIR_NEIGHBORS)) {
          const rank = ranksBefore(rankOf(b), rankOf(a)) ? rankOf(b) : rankOf(a);
          if (top && !ranksBefore(rank, top.rank)) continue;
          const pair = pairs(a, b) ? { u: a, v: b } : pairs(b, a) ? { u: b, v: a } : undefined;
          if (!pair) continue;
          top = { ...pair, rank };
          if (!ranksBefore(best, rank)) return found(pair.u, pair.v);
        }
      }
      return top && found(top.u, top.v);
    };
    // Every ordered pair, its u in rank order (a pair's v is at its u's level
    // and time, so the pair ranks as its u), and the first found. The fields
    // in `later` go last as u: step 4 puts those at the map's time there,
    // which step 3 has asked about already, so its budget reaches the
    // fields at other times before them.
    let asked = 0;
    const scan = (tier: F[], limit: number, later?: ReadonlySet<number>): VectorPairSearch | undefined => {
      const key = (f: F) => [later?.has(f.index) ? 1 : 0, ...rankOf(f)];
      const ordered = [...tier].sort((a, b) => (ranksBefore(key(a), key(b)) ? -1 : ranksBefore(key(b), key(a)) ? 1 : 0));
      for (const u of ordered) {
        for (const v of tier) {
          if (u.index === v.index || tried.has(`${u.index} ${v.index}`)) continue;
          if (asked >= limit) return { capped: true };
          asked++;
          if (pairs(u, v)) return found(u, v);
        }
      }
      return undefined;
    };
    const half = Math.floor(budget / 2);
    const inMoment = new Set(moment.map((f) => f.index));
    // The four steps over the fields `keep` keeps, which ask until `asked`
    // reaches `limit` in all.
    const steps = (keep: (f: F) => boolean, limit: number): VectorPairSearch | undefined => {
      const [atLevel, atTime, any] = [level.filter(keep), moment.filter(keep), onGrid.filter(keep)];
      const early = neighbors(atLevel) ?? neighbors(atTime);
      if (early) return early;
      const inTime = scan(atLevel, Math.min(half, limit)) ?? scan(atTime, Math.min(half, limit));
      if (inTime && !inTime.capped) return inTime;
      return neighbors(any) ?? scan(any, limit, inMoment);
    };
    // The winds first (#2251), then every field. The budget is the search's,
    // across both, and the winds ask at most half of it, so that many winds
    // that pair with nothing (a wind speed at every level) leave the search
    // over every field the rest.
    const wind = steps((f) => winds.has(f.index), half);
    if (wind?.pair) return wind;
    const every = steps(() => true, budget);
    if (every?.pair) return every;
    return { capped: Boolean(every?.capped || wind?.capped) };
  } catch {
    // A handle that no longer holds the field: no pair from it.
    return { capped: false };
  }
}
