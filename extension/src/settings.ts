// The settings the extension reads (#1062), in one place.
//
// The names are public once released: a user writes them in settings.json, so
// none is renamed or removed in a patch. Owner decision on #1062 (question 2):
// only behavior that exists today has a setting, and each later one arrives
// with the feature it configures.
//
// A value VS Code's settings editor would not let the user pick can still be
// typed into settings.json. Such a value is not drawn with as if it were
// right: the setting's default is used, and the user is told once a session
// which setting was set to what.

import * as vscode from "vscode";

import type { MapDefaults } from "./webview/render-panel/shared";

/** The settings section, the part of each name before the first dot. */
const SECTION = "fieldglass";

/** Each setting's name under {@link SECTION}, as `package.json` declares it. */
export const SETTING = {
  colormap: "colormap.default",
  projection: "projection.default",
  coastlines: "overlays.coastlines",
  borders: "overlays.borders",
  graticule: "overlays.graticule",
  csvWarnSizeMB: "export.csvWarnSizeMB",
} as const;

/** The projections `fieldglass.projection.default` may name: the source view
 *  and the map targets, as the picker's option values are spelled. Checked
 *  against `MAP_PROJECTIONS` and the manifest's enum by `commands.test.ts`. */
export const PROJECTION_SETTING_VALUES: readonly string[] = [
  "source",
  "equirectangular",
  "web_mercator",
  "orthographic",
  "polar_stereographic",
  "mollweide",
  "robinson",
  "equal_earth",
];

/** The CSV size, in megabytes, above which an export asks first, when the
 *  setting holds no usable number. */
export const CSV_WARN_DEFAULT_MB = 50;

/** The settings already reported as unusable this session, by name and
 *  value, so each is said once rather than on every map drawn. */
const reported = new Set<string>();

/** Tell the user once that `name` holds `value`, which can't be used, and
 *  that `used` is drawn with instead. */
function reportUnusable(name: string, value: unknown, used: string): void {
  const key = `${name}=${JSON.stringify(value)}`;
  if (reported.has(key)) return;
  reported.add(key);
  void vscode.window.showWarningMessage(
    `Fieldglass: the setting ${SECTION}.${name} is ${JSON.stringify(value)}, which isn't a value it takes. Using ${used} instead.`,
  );
}

function config(): vscode.WorkspaceConfiguration {
  return vscode.workspace.getConfiguration(SECTION);
}

/** A boolean setting; anything else is reported and read as `false`, the
 *  default of every boolean setting here. */
function flag(name: string): boolean {
  const v = config().get<unknown>(name, false);
  if (typeof v === "boolean") return v;
  reportUnusable(name, v, "false");
  return false;
}

/** The colormap a map is drawn in until the user picks one, or `undefined`
 *  for the one the renderer draws in anyway (the registry's first). A name
 *  not in `known` is reported, and the registry's first is used. */
export function defaultColormap(known: ReadonlySet<string>, registryFirst: string | undefined): string | undefined {
  const v = config().get<unknown>(SETTING.colormap);
  if (v === undefined || v === registryFirst) return undefined;
  if (typeof v === "string" && known.has(v)) return v;
  reportUnusable(SETTING.colormap, v, registryFirst ?? "the default colormap");
  return undefined;
}

/** What a newly opened map starts from. */
export function mapDefaults(): MapDefaults {
  const p = config().get<unknown>(SETTING.projection, "source");
  let projection = "source";
  if (typeof p === "string" && PROJECTION_SETTING_VALUES.includes(p)) projection = p;
  else reportUnusable(SETTING.projection, p, '"source"');
  return {
    projection,
    coastlines: flag(SETTING.coastlines),
    borders: flag(SETTING.borders),
    graticule: flag(SETTING.graticule),
  };
}

/** The size in bytes above which a CSV export asks before it writes. */
export function csvWarnBytes(): number {
  const v = config().get<unknown>(SETTING.csvWarnSizeMB, CSV_WARN_DEFAULT_MB);
  if (typeof v === "number" && Number.isFinite(v) && v >= 0) return v * 1024 * 1024;
  reportUnusable(SETTING.csvWarnSizeMB, v, String(CSV_WARN_DEFAULT_MB));
  return CSV_WARN_DEFAULT_MB * 1024 * 1024;
}

/** Forget what was reported, so a test sees each report again. */
export function forgetReportedSettings(): void {
  reported.clear();
}
