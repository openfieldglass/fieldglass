# Copy standard

The words the extension shows a person: panel headings and captions, the "Not
available" line, notes, prompts, error and refusal messages, tooltips and
command titles. It is short on purpose, so every change to that copy can follow
it (#1057). The docs voice for READMEs and the CHANGELOG is in
`.claude/rules/conventions.md`.

## Field, variable, message

- Say **field** for whatever a panel draws, in any format. Say **variable**
  for a NetCDF, HDF5 or Zarr variable, as those formats name it.
- Say **message** only for GRIB, and only where the text is about a GRIB
  message: the message list, a message's Details, a refusal about a message.
  A GRIB panel's heading names its field as the list row does,
  `Temperature · 1000 hPa (K)`, without the message number. Text that a
  NetCDF or Zarr panel can show says field or variable, even when the same
  code also serves GRIB.

## Grid families

- Name a grid family in plain words, never by the reader's token. `space_view`
  reads "satellite view", `latlon` "lat/lon", `lambert` "Lambert conformal",
  `curvilinear` "2-D coordinate", and `source` (a slice nothing places)
  "unplaced".
- The names come from one table, `GRID_FAMILY_NAMES` in
  `extension/src/grid-names.ts`. Read it through `gridFamilyName`, and write a
  "not yet supported" reason with `notYetReason`, so the panel and the CSV
  prompt say it in the same words. Don't spell a family name out anywhere else.
- A template the readers don't model is named by its number: "grid template
  3.4" (GRIB2), "grid type 90" (GRIB1).
- A family Rust adds fails `extension/src/test/unit/grid-names.test.ts` until
  it has a name in the table. The test reads families written as a string
  literal or a `&str` const. A family Rust computes some other way fails the
  test too, until the test lists that expression with the source of its values.

## Where a field comes from

- A panel's header opens with a breadcrumb: the format badge (`GRIB2`,
  `NetCDF`, `Zarr`), then the file or store, the field, and where it sits,
  joined by ` › `: `ERA5_2024.nc › air › level 850 hPa › time 2024-01-01`.
  Notes about the picture that are no place in the file (a Compare map's
  Field B, a band limit) follow after ` · `.
- A tab title is the field, then the file or store: `air · ERA5_2024.nc`.
- A store whose root is an array is named after the store.

## Sentences

- Plain, whole sentences that say what happened and, where there is one, what
  to do next. No internal names: no type, function, field or enum value
  (`placement`, `unplaceable`, `GridSupport`).
- Rust's own error and refusal text is shown as Rust wrote it. Map a raw token
  in it at the display layer, as the caption does with Rust's
  `source: {family}` lead, rather than changing the Rust text.
