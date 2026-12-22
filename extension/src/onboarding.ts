// The Get Started walkthrough's sample file (#1069).
//
// The walkthrough (`contributes.walkthroughs` in package.json) opens the
// sample, has the user probe it and step through its months, and export the
// map. The sample is a public-domain NOAA file shipped in `samples/`, whose
// NOTICE.md records where it came from.

import * as vscode from "vscode";

/** Open Sample File, the walkthrough's first step. */
export const OPEN_SAMPLE_COMMAND = "fieldglass.openSample";

/** The sample, under the extension's folder: sea surface temperature for
 *  four months of 2023 (ERSST v5), one NetCDF-4 variable on a time axis. */
export const SAMPLE_PATH = ["samples", "ersst_v5_2023_sst.nc"] as const;

/** Where the sample is in the extension at `extensionUri`. */
export function sampleUri(extensionUri: vscode.Uri): vscode.Uri {
  return vscode.Uri.joinPath(extensionUri, ...SAMPLE_PATH);
}

/** Open the sample in Fieldglass's editor, `viewType`. Resolves once VS
 *  Code has opened it. */
export async function openSample(extensionUri: vscode.Uri, viewType: string): Promise<void> {
  await vscode.commands.executeCommand("vscode.openWith", sampleUri(extensionUri), viewType);
}
