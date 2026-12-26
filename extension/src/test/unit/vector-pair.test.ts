// The pair the Vectors row starts on, ranked by level (#2251, #2565).

import * as assert from "assert";

import type { LevelCoordinate, VectorMismatch, VectorPairing } from "../../api.generated";
import { defaultVectorPair, messageCandidate } from "../../vector-pair";

/** A message of parameter `parameter` at `level`, at one time. */
interface Message {
  index: number;
  parameter: string;
  levelCoordinate: LevelCoordinate | null;
}

const at = (pascals: number): LevelCoordinate => ({ kind: "pressure", pascals });

/** A handle that pairs a u wind with a v wind and says two levels differ,
 *  as Rust does, by the messages' coordinates. */
function handle(messages: Message[]) {
  const of = (i: number) => messages.find((m) => m.index === i)!;
  return {
    vectorPairing: (u: number, v: number): VectorPairing =>
      of(u).parameter.startsWith("u") && of(v).parameter.startsWith("v") ? "recognized" : "not_a_pair",
    vectorMismatch: (a: number, b: number): VectorMismatch => {
      const [x, y] = [JSON.stringify(of(a).levelCoordinate), JSON.stringify(of(b).levelCoordinate)];
      return { level: x === y ? null : [x, y], time: null, run: null, ensemble: null, derivedForecast: null } as VectorMismatch;
    },
  };
}

const candidate = (m: Message) =>
  messageCandidate({
    ...m,
    units: "m s-1",
    referenceTime: "2026-01-01T00:00:00Z",
    forecastHours: 0,
    originatingCentreCode: 98,
    fingerprint: { edition: "grib1", timeRange: 0, timeUnit: 1, p1: 0, p2: 0 } as never,
  });

/** The pair the row starts on over `messages` for the map of the last. */
function pairFor(messages: Message[]): [number, number] | undefined {
  const shown = messages[messages.length - 1]!;
  const found = defaultVectorPair(handle(messages), shown, messages, () => true, candidate);
  return found.pair && [found.pair.u, found.pair.v];
}

suite("The Vectors row ranks pressure levels by nearness (#2565)", () => {
  // Rust places GRIB1 type 210 (pascals, at every center but NCEP), NCEP's
  // type 126 (pascals) and type 100 (hectopascals) as one pressure in
  // pascals (`tests/level_coordinate.rs`), so the row compares them as it
  // compares GRIB2 isobaric surfaces. The first pair in the file is 450 hPa
  // from the map, the second 150 hPa.
  test("the nearer pressure pair wins over the first in the file", () => {
    const messages: Message[] = [
      { index: 0, parameter: "u-component of wind", levelCoordinate: at(25000) },
      { index: 1, parameter: "v-component of wind", levelCoordinate: at(25000) },
      { index: 2, parameter: "u-component of wind", levelCoordinate: at(85000) },
      { index: 3, parameter: "v-component of wind", levelCoordinate: at(85000) },
      { index: 4, parameter: "Temperature", levelCoordinate: at(70000) },
    ];
    assert.deepStrictEqual(pairFor(messages), [2, 3], "850 hPa is 150 hPa from 700 hPa");
  });

  test("a pressure level beside a 10 m wind takes the nearest pressure level", () => {
    const messages: Message[] = [
      { index: 0, parameter: "u-component of wind", levelCoordinate: { kind: "height_above_ground", meters: 10 } },
      { index: 1, parameter: "v-component of wind", levelCoordinate: { kind: "height_above_ground", meters: 10 } },
      { index: 2, parameter: "u-component of wind", levelCoordinate: at(50000) },
      { index: 3, parameter: "v-component of wind", levelCoordinate: at(50000) },
      { index: 4, parameter: "Temperature", levelCoordinate: at(70000) },
    ];
    assert.deepStrictEqual(pairFor(messages), [2, 3]);
  });

  test("a mean sea level map takes the 10 m pair, as a map at the ground does", () => {
    const messages: Message[] = [
      { index: 0, parameter: "u-component of wind", levelCoordinate: at(100000) },
      { index: 1, parameter: "v-component of wind", levelCoordinate: at(100000) },
      { index: 2, parameter: "u-component of wind", levelCoordinate: { kind: "height_above_ground", meters: 10 } },
      { index: 3, parameter: "v-component of wind", levelCoordinate: { kind: "height_above_ground", meters: 10 } },
      { index: 4, parameter: "Pressure reduced to MSL", levelCoordinate: { kind: "mean_sea_level" } },
    ];
    assert.deepStrictEqual(pairFor(messages), [2, 3]);
  });

  test("a level of another type is not compared with the map's", () => {
    // Sigma 0.995 is not 0.995 Pa from a map at 1 Pa.
    const sigma: LevelCoordinate = { kind: "other", levelType: 107, value: 0.995 };
    const messages: Message[] = [
      { index: 0, parameter: "u-component of wind", levelCoordinate: sigma },
      { index: 1, parameter: "v-component of wind", levelCoordinate: sigma },
      { index: 2, parameter: "u-component of wind", levelCoordinate: at(50000) },
      { index: 3, parameter: "v-component of wind", levelCoordinate: at(50000) },
      { index: 4, parameter: "Temperature", levelCoordinate: at(1) },
    ];
    assert.deepStrictEqual(pairFor(messages), [2, 3]);
  });
});
