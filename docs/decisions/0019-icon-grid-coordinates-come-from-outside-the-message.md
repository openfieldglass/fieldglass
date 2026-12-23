# 0019 — An ICON grid's coordinates come from outside the message

**Status:** Accepted (2026-12-10, the owner's four decisions on #419). Written
2026-12-11. Governs the ICON epic #1984: #1985, #1986, #420, #1987 and #1988,
with #1989 and #1990 after them. D3, D8 and D9 below, and the rules marked
"(this record's call)" inside other decisions, are this record's own calls.
The owner accepted D3, D8 and D9 on 2026-12-13. The API note under
Consequences corrects the wording of owner decision 3.

## Context

ICON is DWD's model, run on a mesh of spherical triangles. DWD publishes it
worldwide and free under CC BY 4.0, and since its 2026 open-data move
(#1942) ICON-D2 and the new ICON-EU nest are published only on that native
mesh. GDAL can't open those files, and most people remap them with CDO before
any other tool can read them. Fieldglass lists their messages today and does
nothing else with them, because `gds.rs` reads grid template 3.101 as
`GridTemplate::Unsupported(101)`.

GRIB2 grid definition template 3.101, "General unstructured grid", carries no
coordinates at all. After the common part of section 3 it holds four fields:

| Octets | Field (WMO) | eccodes key |
| --- | --- | --- |
| 15 | Shape of the Earth (Code Table 3.2) | `shapeOfTheEarth` |
| 16–18 | Number of grid used, defined by the originating center | `numberOfGridUsed` |
| 19 | Number of grid in reference, for the dependent grids of one mesh | `numberOfGridInReference` |
| 20–35 | UUID of the horizontal grid, 16 bytes | `uuidOfHGrid` |

The WMO notes (as NCEP reproduces them) explain the reference number. One
mesh has several dependent grids, such as the cell centers, the polygon
vertices and the edge midpoints, and each has its own coordinates. So a
message names its mesh by the UUID and the grid number, and names which of the
mesh's point sets its values sit on by the reference number. Which number
means which point set is the originating center's convention, not WMO's:
ECMWF's ocean grids in eccodes (`localConcepts/ecmf/unstructuredGridSubtype.def`)
number theirs T, U, V, W, F, C and N, from 1 to 7. The coordinates themselves
are identical for every message on a mesh, which is why the format leaves them
out: ICON's global grid has 2,949,120 cells, and repeating their positions in
every message would be most of the file.

So the coordinates have to come from somewhere else, and choosing where is a
product decision rather than a decode one. DWD publishes two sources:

- **CLAT and CLON messages.** Ordinary GRIB2 messages on template 3.101,
  parameters 0/191/1 (geographical latitude) and 0/191/2 (geographical
  longitude), published beside every other field under
  `https://opendata.dwd.de/weather/nwp/v1/m/<model>/p/{CLAT,CLON}/r/<run>/s/`.
  Each is its own file, and both are named `PT000H00M.grib2`. They are small:
  CCSDS-packed at 16 bits, which keeps positions to about 27 m on D2 and
  430 m on the global grid. D2's CLAT for the 00 UTC run of 2026-12-11 is
  585,941 bytes and its CLON 586,465.
- **The ICON grid NetCDF files.** They hold `clat` and `clon` in radians, the
  vertices and the neighbor tables, and the grid's UUID and number as
  attributes. They are 342 MB to 1.86 GB each. MPI-M hosts them, and their
  license is unverified (related MPI-M data is CC BY-NC-SA).

One D2 run, read with eccodes 2.34.1 (`grib_ls`, `grib_dump -O`) on
2026-12-11, shows what a matcher has to tell apart:

| File (D2, 2026-12-11 00 UTC, step 0) | Grid used | Grid in reference | Points | Parameter |
| --- | --- | --- | --- | --- |
| `CLAT` | 47 | 1 | 542,040 | 0/191/1 |
| `CLON` | 47 | 1 | 542,040 | 0/191/2 |
| `ELAT` | 47 | 3 | 814,128 | 0/191/1 |
| `T_2M` | 47 | 1 | 542,040 | 0/0/0 |

All four carry the same `uuidOfHGrid`
(`c6b12daa-91ad-6404-5b26-c1b6452a2a20`). `ELAT` is the latitude of the edge
midpoints: same mesh, same grid number, same parameter as `CLAT`, and a
different point set. A matcher that keyed on the UUID alone could place
`T_2M` by the edges. The scoping pass on #419 (2026-12-10) gives the other
grids as EU nest 62 with 768,608 cells and global 26 with 2,949,120.

eccodes is no help with positions. Its `template.3.101.def` (checked in the
2.45.0 source tree; 2.34.1 behaves the same) leaves the unstructured iterator
commented out, so it decodes a 3.101 message's values and reports no latitude
or longitude. CDO's `remapnn` with `setgrid` and the grid file is the raster
oracle instead.

Two pieces of the existing design shape the answer. ADR-0005 says the host
fetches and Rust is a function of the bytes it is given. ADR-0006 says a host
is a binding over `Session` and writes nothing of the engine. And the
`SpatialIndex` behind `GridGeometry::Lookup` (#437) already draws a grid that
is only a list of cell centers: probe, the long CSV, reprojection and overlays
all work through it for NetCDF swaths and tripolar meshes.

## Decision

The owner answered four questions on #419 on 2026-12-10; they are called
owner decisions 1 to 4 here. The same day the owner accepted the scoping
comment's answers on resolution order, cache, layer split and hosts "as
proposed". This record's decisions are numbered D1 to D10, and each says
which of those it comes from. D3, D8 and D9 come from neither: they are this
record's calls, which the owner accepted on 2026-12-13. So are the rules
marked "(this record's call)" inside a decision that otherwise comes from the
owner or the scoping proposal.

Names below are provisional, in the sense of
[`docs/architecture/planned/README.md`](../architecture/planned/README.md):
the implementing issue may rename them, and a name the codebase already uses
wins over a new one.

### D1. Two coordinate sources, both in 0.7.0 (owner decision 1)

A grid's cell positions come from either of:

- a CLAT and CLON pair of GRIB2 messages on the same grid, or
- an ICON grid NetCDF file, of which only `clat` and `clon` are read, by
  range, never the whole file (#1988). Its vertices are read later, by the
  same rule, for the exact triangles of #1989.

Both are matched to fields the same way (D3). Fieldglass bundles no
coordinates for any grid.

### D2. The order coordinates are looked for in (scoping proposal, accepted)

1. CLAT and CLON messages already in the same file.
2. Coordinates already attached to the session (`Session::attach_grid`).
3. The host's remembered association from a grid's UUID to a file.
4. Sibling files in the same folder, read for their headers only. The
   extension does this; the browser host has no folder to look in.
5. Files the user picks. The picker accepts more than one file, because DWD
   publishes CLAT and CLON separately (this record's call). Within one pick, a
   file whose coordinates match no field is skipped and reported; it doesn't
   fail the rest of the pick.
6. Later, an opt-in download (#1990, deferred; D6).

Steps 1 and 2 happen inside `Session`. Steps 3 to 6 are a host's, and each
ends in the host handing bytes to step 2.

A remembered association (step 3) that no longer passes the match of D3, for
example because the file was replaced, is dropped, and resolution falls
through to step 4 (this record's call).

The folder of step 4 is read at its top level only, never the folders
below it, and when more than one file there could serve, the host asks the
user rather than guessing (owner decision 3 on #1987, 2026-12-15). The PR for
#1987 reads decision 3 as about files that disagree: when attaching them all
would be refused, the host asks which to use. Files that can all be
attached together, such as a CLAT and a CLON, or two copies of one CLAT,
are all attached without asking; that reading is the PR's, not the owner's.
The look reads at most 64 MiB of any one file, so a file that is mostly
something else costs a bounded read; a file the user chooses has no limit.
The extension remembers in step 3 only files the user chose, not ones it
found in the folder, and for each grid only the files that serve it
(#1987).

Attaching a half the session already has, with the same value at every
point, changes nothing and is not refused; other values for it are refused,
and the first kept (owner decision 1 on #1987). A host can't ask a session
which grids it holds coordinates for, and doesn't need to: it tracks what it
attached itself (owner decision 2 on #1987, which defers such a listing).

A CLAT without its CLON, or the reverse, is held by the session until its
partner arrives, from the same file or a later attach. Until then the grid
stays unresolved (this record's call).

Coordinates count for a step only when they give positions: the two halves
must place at least one point that has both a latitude and a longitude, and
the points must not all share one place. Halves from step 1 that don't, such
as an all-masked CLAT or a CLAT and CLON whose masks don't overlap, are passed
over, and halves attached in step 2 are taken in their place. Two messages
for one half in one source with other values are a guess, so neither is
used: the session's own file then falls through to step 2, and an attached
file is refused (this record's call, from the review of #2049). Two that
are the same coordinate are one, and the first is used (#2257): DWD
publishes a CLAT and a CLON for every ICON-EPS member, which differ only in
the member's number, so a file of several members holds each half several
times.

Reading a coordinate passes over every point of its grid, and a message that
reuses an earlier message's bitmap (§6 indicator 254) asks for that pass in
a few bytes of its own. So the reader counts what it reads that the bytes
don't pay for, one for each point past the bits of the message's own §7,
over one attach or over the session's own file, and stops past a limit it
may change in any release (#2316; today 2^25 points). An attached file is
then refused, and a half in the session's own file is passed over as one
that does not decode. A copy whose §5, bitmap and §7 are those of the first
is the same coordinate, and is not decoded again. Halves with a bitmap of their
own, or none, pay for their reading and count nothing.

Two copies of one half are the same coordinate when they give values to the
same points and differ at each by no more than their two packings store,
one step of each one's stored integers or 32-bit floats. Values stated
exactly (a grid file's, 64-bit floats) or packed with no stated bound (lossy
JPEG 2000) must be equal, and longitudes are compared around the circle. The reader also caps the difference and may tighten the cap in any
release; that cap is not part of the rule (owner decision on #2257,
2026-12-17). Today it is 0.01°, or half the spacing the reader measures
between the grid's cells where that is less. Half the spacing, because
packings coarse enough to store a cell's position as its neighbor's would
otherwise let a copy a cell off agree with the real one: MeteoSwiss's
ICON-CH1 has cells about 0.006° apart, closer than 0.01°. The spacing is
measured only when both halves of the grid are at hand: in the session, or
in the bytes being attached. A half attached before its other half gets
0.01° alone, so the same bytes split across two calls can attach copies
that one call refuses.

A small table from grid number to model name, keyed by center as well (for
center 78: 47 is ICON-D2, 62 the EU nest, 26 global; keying it by center is
this record's call), may name a grid in a message. It is never used to match coordinates to a field. DWD regridded
ICON-EU in 2026, so a table can be out of date, and content can't.

### D3. A field and its coordinates match on four things (this record's call)

Owner decision 1 says coordinates are matched "by `uuidOfHGrid` and the grid
number". This record widens that key, and the owner accepted that on
2026-12-13, because the D2 `ELAT` file above shares both with `CLAT` and is a different
set of points. Coordinates answer for a field when all four agree:

- `uuidOfHGrid` (for the NetCDF, its `uuidOfHGrid` attribute),
- `numberOfGridUsed` (for the NetCDF, its `number_of_grid_used` attribute),
- `numberOfGridInReference`. CLAT and CLON carry their own. For the NetCDF,
  `clat`/`clon` are the cell centers, which DWD numbers 1; that is DWD's
  convention, and the NetCDF source is read only for DWD's grids,
- the point count, which is section 3's `numberOfDataPoints`, not the count
  of decoded values. For the NetCDF it is the length of the cell dimension.

A mismatch on any of the four refuses the pair, with a reason naming the field
that differs. On `attach_grid`, coordinates that match no field in the
session are passed over and named in the result, with the field of the key
that differs, and the others in the same file are attached; a file none of
whose coordinates match is refused with that reason, and the messages stay
`grid_unresolved` (#2282). So a file of coordinates for several of a grid's
point sets, as ECMWF's ocean grids have, attaches the sets a field is on.

CLAT and CLON are recognized from any center (owner decision on #2256,
2026-12-17). This replaces the first release's rule, which read them only
from center 78 and so never placed MeteoSwiss's ICON-CH1 and ICON-CH2 (center
215), whose horizontal constants carry their own CLAT and CLON. 0/191/1 and
0/191/2 are WMO's geographical latitude and longitude, so they mean the same
from every center, and the four numbers above decide every pairing. ECMWF's
eccodes concepts name the same parameters on its ocean grids, on reference
points 1 to 7, and the key pairs those correctly too. The grid NetCDF stays
DWD-only, because `clat` and `clon` being reference 1 is DWD's convention, and
so do the download hints of D6. Revisit if a center turns up whose 0/191/1 on
3.101 is not positions.

### D4. Where the work is done (scoping proposal, accepted)

- `fieldglass-grib2` parses 3.101 into its own template with the shape of the
  Earth, `number_of_grid_used`, `number_of_grid_in_reference`,
  `uuid_of_h_grid` and the point count, and decodes the values as one row of
  N cells (`ni` = N, `nj` = 1) through the existing packings (#1985). It also
  recognizes CLAT and CLON as coordinates for their grid. It links nothing
  new, and it holds no URL.
- `fieldglass-core` gains a flag and one `GridGeometry` arm. The flag says a
  lookup grid has no rows and columns, so contours and vectors are refused on
  it (#1986); that is a defect today for any lookup grid that is one row of
  cells, not only ICON's. The arm is the unstructured identity of D9 (this
  record's call; the scoping proposal said the flag only). Core adds no
  dependency (conventions, "A format crate stays lightweight").
- The `fieldglass` umbrella matches coordinates to fields (D3), builds the
  `SpatialIndex` over the matched centers, and memoizes it per grid key in the
  session (D5). Drawing is by nearest cell, through the existing
  `GridGeometry::Lookup` warp (#420). Reading a grid NetCDF needs the
  umbrella's `netcdf` feature beside `grib2`; `fieldglass-grib2` never links
  the NetCDF reader.
- Hosts own discovery and policy: which files to look at, what to remember,
  what to ask the user.

Decode stays independent of rendering. A 3.101 field decodes with no
coordinates at all, and coordinates change only where its cells are drawn
(conventions, "Decode is decoupled from rendering").

### D5. What is cached, and where (scoping proposal, accepted)

The index lives in memory, memoized per grid key (the four fields of D3) in
`Session`, for the reasons ADR-0011 memoizes a placement: it is a pure
function of the coordinates, it is bounded by the number of grids rather than
by use (every field on D2 shares one), and every host needs it. Nothing is
written to disk by the crates.

What it costs is set by the points that have a position, not by the count
a header declares (from the review of #2049). A coordinate is decoded by
the reader's own decode, under its field cap, and only its points with a
value are kept. The index is built over the points that have both
(`SpatialIndex::from_cells`). Before the index is built, the two
coordinates must be able to give every point a place of its own: at most
`2^bits` values for a packing that stores `bits` a value, or a count of the
values otherwise. When both packings state their width and the pair is
the only one its grid would have, that is asked of §5 and §6 before either
half is decoded. So listing a crafted file costs at most about one
ordinary decode of one coordinate message. A grid NetCDF file's centers
can deflate to well under a bit a cell, as a regular grid's do, so what a
file stores does not bound what reading it builds. A host that attaches a
file nobody chose gives a limit on what the coordinates are read into,
budgeted at 16 bytes a point for the point count the matching field
declares, and a grid past it is refused from the file's headers
(`Session::attach_grid_source_within`; the extension's look beside a field
uses 64 MiB, #2206). A file the user chose has no limit: one picked with
Choose Grid File…, and one remembered from that choice.

An attach that completes a grid's pair builds the index to check that the
pair places the grid, and keeps it as the grid's placement, so the listing
after it builds nothing (#2207). A pair in the session's own file has its
index built when the grid is first listed, not deferred to the first render,
because the listing reports the extent, which needs every center the index
holds.

A build canceled partway (#1527) keeps nothing: the call fails as
`canceled`, the grid is built again by the next call that asks about it,
and the points the build counted against the session's budget for its own
file (D2) are given back (#2324). A canceled decode is no coordinate that
does not decode, so it is never passed over for the next pair.

The memo is per session, and that has a cost. DWD publishes each step of a
run as its own file, so a user who opens all 48 steps of a D2 run opens 48
sessions and builds the 542,040-cell index 48 times, holding each until its
session closes. In the browser, wasm memory grows and never shrinks. Sharing
one attached grid, behind an `Arc`, across sessions is a later option and is
not part of 0.7.0.

Only the host persists anything. The extension keeps the UUID-to-file
associations in its `globalStorageUri`, with a command that clears them
(#1987). In 0.7.0 it keeps no copy of any coordinates. If #1990 lands, the
downloaded CLAT/CLON go in the same place under the same Clear command.

Offline changes nothing, because no step makes a request.

### D6. No network access in 0.7.0 (owner decision 2)

Fieldglass makes no network request for an ICON grid in 0.7.0. When a grid is
missing, the host names it (number and model) and says, as text, where DWD
publishes its CLAT and CLON (the `weather/nwp/v1/m/<model>/p/{CLAT,CLON}/`
layout), and offers to pick files. The crates hold no URL; the host writes
that text.

The opt-in download stays deferred as #1990. When it comes it is never
silent: a setting that is off by default, then a prompt per grid naming the
URL and the size, from DWD over HTTPS only. Not from MPI-M's server, which
answers on HTTP only, unless the file's SHA-256 is pinned. The browser host
can't fetch from opendata.dwd.de directly in any case, because the server
sends no CORS headers; a browser app needs its own proxy.

### D7. A new `grid_unresolved` state (owner decision 3)

A 3.101 field whose coordinates are not available reports a new placement,
`Placement::GridUnresolved`, spelled `grid_unresolved` on the wire. It is
separate from `unsupported`. The meaning of each:

- `unsupported`: this build does not model the template. Nothing the user
  supplies will fix it; a newer build might.
- `grid_unresolved`: this build models the template and draws it, and the
  coordinates are in a file the user can supply. Attaching them fixes it.
- `predefined_unresolved` (GRIB1 only): the message names a catalog grid this
  build doesn't have. Like `unsupported`, only a build can fix it.

Where it is reported (this record's call). `MessageInfo::placement` and
`MessageListing::placement` report it. So do `Georef::placement` and
`ListedGrid::placement`, because a 3.101 grid is described (its shape and its
identity are known) and only its positions are missing, and `Placement::of`
answers it from the geometry of D9. That is unlike `predefined_unresolved`,
whose documentation promises a `Georef` never reports it because no grid is
known at all; that promise is unchanged.

The state carries the grid's `uuidOfHGrid`, its grid number, its reference
number and the model name where the table of D2 knows it. These travel in a
sibling of `placement`, not inside the enum value (D8), on `MessageInfo` and
`MessageListing`. The sibling is `null` for every grid that is not 3.101.
The UUID is spelled on the wire in lowercase, hyphenated 8-4-4-4-12, as in
the Context above (this record's call).

What a `grid_unresolved` message does:

- It lists normally, with its metadata.
- Its values decode, so statistics and the matrix CSV work. Its
  `GridSupport` takes nothing that needs a position (no contours, vectors,
  long CSV, zonal mean or bilinear), and it is not reprojectable.
- Render, warp, probe and contours refuse it. Hosts don't reach those calls,
  because they read the placement first; a refusal that does happen names the
  grid it needed. #1072 decides the shape of structured error context, and
  this refusal follows it.
- Hosts act on the state as data. The extension's `messageIsRenderable` stays
  false for it, and `unrenderableReason` gains a case; the panel offers
  "Choose grid file..." (#1987). No host reads the refusal's wording to decide
  anything.

Once coordinates matching its key are attached, the same message reports
`placed`, and a host lists it again to see that. Attaching adds a source.
Which source wins when two match the same key is not settled here (see the
last section).

### D8. The identifying data sits beside the state, not inside it (this record's call)

`Placement` is `Copy`, a plain string on the wire, and has a published
`Placement::ALL` and `as_str`. A variant that carried the UUID and model would
make it an object on the wire and lose `Copy`, and every host would change how
it reads `placement`. #574 already settled the same question for `Georef`:
the corners stay a plain value, and `placement` beside them says which absence
a `null` is. By that analogy `grid_unresolved` is a unit variant, and the
grid's identity is its own sibling field. Owner decision 3 says the state
"carries" the identity and doesn't say how; this is the reading this record
takes, which the owner accepted on 2026-12-13.

### D9. An unresolved grid still has an identity (this record's call)

Until coordinates arrive, the geometry of a 3.101 grid is a new
`GridGeometry` arm in core (the enum is `#[non_exhaustive]`) carrying the
grid's unstructured identity: `uuidOfHGrid`, `numberOfGridUsed`,
`numberOfGridInReference` and the point count. Two things need it:

- `Placement::of` reads a geometry's `dims()` and `lonlat_bbox()`. Over the
  existing `Unsupported` arm that answers `no_raster`, and the grid's label
  would read `unsupported(3.101)` beside a `grid_unresolved` placement. Over
  the new arm `Placement::of` answers `grid_unresolved`, and the label names
  the unstructured grid.
- The alignment gate. `align::aligned` compares an `Unsupported` geometry by
  its label when it has no declared geometry, so two 3.101 fields from
  different meshes with the same point count would line up by a label like
  `unsupported(3.101)` alone, which is the class of bug #962 was. The new arm
  compares by its identity. Combining or comparing two `grid_unresolved`
  fields value by value is allowed only when their identities are equal, and
  refused otherwise.

The message list keeps this arm after the grid is placed (from the review of
#2049). A placed grid's `geometry` is a lookup over every cell center, 2 ×
542,040 numbers on D2, which napi's JSON conversion refuses past a million
values and the browser host spent about 650 ms and 20 MB a call building.
So `MessageInfo::grid` for a placed 3.101 grid reads `placed`, kind
`lookup`, with its shape and extent, and its `geometry` is the identity arm;
`MessageListing` carries no geometry at all. The cell centers stay behind
`decode`, `probe` and the render calls, whose `Field::georef` carries them.

### D10. The test fixture is real DWD data (owner decision 4)

The fixture is one real ICON-D2 field plus its CLAT and CLON, about 2 MB
(the files above are 585,941, 586,465 and 795,391 bytes), from DWD open data
under CC BY 4.0 ("Source: Deutscher Wetterdienst"), with the URL, the run time
and the SHA-256 of each file in `tests/fixtures/NOTICE.md` (#1985). The global
grid, about 5 MB, stays a `tools/fetch_samples.sh` sample. No MPI-M grid
NetCDF is committed until its license is confirmed; #1988 tests with a small
synthetic file of the same layout and checks the real D2 grid locally,
recording that in its PR.

The oracles are eccodes 2.34.1 for values (with `.eccodes.ref.json`
snapshots, as for every GRIB fixture), CDO `remapnn` with `setgrid` for the
rendered raster, and the grid file's own `clat`/`clon` for positions, which
must agree with CLAT/CLON within their 16-bit packing.

## What was rejected

- **Bundling coordinates for known grids.** About 1 MB for D2 and 5 MB for
  global, in every build, and it goes stale the day DWD regrids, as it did for
  ICON-EU in 2026.
- **Downloading by default.** A viewer that makes network requests because a
  file was opened is something a user can reasonably refuse, and the first
  release can teach the user where the file is instead.
- **The grid NetCDF only, or CLAT/CLON only.** CLAT/CLON are small and sit
  beside the data, so they suit most users; the grid file is exact and carries
  the vertices the triangle drawing needs. The owner took both (owner
  decision 1).
- **Reusing `unsupported`.** It would tell the user the build can't read the
  file when one more file would draw it, and a host could only tell the two
  apart by reading the template label.
- **Reusing `predefined_unresolved`.** Its documentation promises that only
  `MessageInfo::placement` reports it and that a `Georef` never does, and its
  fix is a catalog in the build, not a file from the user.
- **A variant carrying data.** D8.
- **Keeping an unresolved 3.101 grid in the `Unsupported` geometry arm.**
  `Placement::of` would answer `no_raster` for it, its label would read
  `unsupported(3.101)` beside a `grid_unresolved` placement, and the opaque
  grid fingerprint in core (an FNV hash) can't give the identity back to
  compare or report. D9 takes a new arm instead.
- **Matching on the UUID and grid number alone, or on a table.** The D2
  `ELAT` file shows why the reference number and the point count are part of
  the key; DWD's 2026 regrid shows why a table can't be.
- **Matching in each host.** It would be written twice and drift, which is
  what ADR-0006 exists to stop. The host finds files; the session decides
  whether they fit.
- **A separate mesh renderer.** It would split probe, overlays and export
  away from the raster pipeline, which already draws a list of cell centers.
- **Resolution in `core` or in `fieldglass-grib2`.** Reading a grid NetCDF
  would make the GRIB2 crate link the NetCDF reader, and a policy about which
  files to look at belongs to a host.

## Consequences

- **Rust API: this is a break, which contradicts the wording of owner
  decision 3.** That decision calls the new value non-breaking for Rust
  because `Placement` is `#[non_exhaustive]`. The enum part is true: a
  downstream `match` already has a wildcard and keeps compiling. But
  `Placement::ALL` is typed `[Placement; 5]` and becomes `[Placement; 6]`,
  and the `as_str` doc lists the five spellings. Changing a public constant's
  type is a break under ADR-0018. This needs the owner's acknowledgement. It
  is allowed in 0.7.0, which is a minor: #1985 carries the `breaking` label,
  and whichever breaking PR merges first raises `tools/semver-release-type`.
  From 0.7.0 the constant is `&'static [Placement]` (#2082), so a later new
  placement no longer changes its type.
- **npm.** A new enum value on a returned type is allowed (#1871). Callers
  already have to handle a value they don't know, and the extension's
  `unrenderableReason` has a default case. The sibling field is a new output
  field, which is also allowed. `api.schema.json`, both generated
  declarations and the conformance suite are regenerated together, as the
  merge rule in the conventions requires.
- **Conformance.** The key set grows by the sibling field, and the suite gains
  a subject in each state: a D2 field alone (`grid_unresolved`) and one with
  CLAT/CLON attached (`placed`). A host must forward the new field.
- **A session is no longer only a function of one file.** After
  `attach_grid`, a message's placement depends on what was attached. A host
  lists again after it attaches. ADR-0011's purity argument holds per grid
  key only once the precedence question below is settled.
- **Range reading of a grid NetCDF needs a host source.** `attach_grid(bytes)`
  suits CLAT/CLON. A 1.86 GB grid file needs the `ByteSource` form, mirroring
  `Session::open_source`, and the extension has no file-backed `ByteSource`
  today. #1988 adds it, following ADR-0005.
- **Contours and vectors are refused on any lookup grid with no rows and
  columns** (#1986), which fixes a defect for unstructured NetCDF as well.
- **ICON is drawn by nearest cell first.** A cell shows as the area nearest
  its center, not as its triangle, until #1989.
- **The extension gains a stored association and a Clear command**, its first
  persistent state about a user's files outside settings.

## Not settled here

None of the four owner decisions answers these. They are left for the owner
or the implementing issue:

- Which source wins when two match the same grid key, for example CLAT/CLON
  in the file (16-bit) and an attached grid NetCDF (exact). The order in D2
  says the in-file pair; precision would say the NetCDF.
- Whether a session can drop attached coordinates, or only gain them.
- Whether the model-name table is keyed on the center and grid number
  (coarse, and a number could be reused) or on the UUID (exact, and needs
  every UUID).
- Whether the sibling field also sits on `Georef` and `ListedGrid`, and
  whether it is present for a resolved 3.101 grid, so the panel can name the
  grid it drew with.

## When to revisit

A second center's convention already exists: ECMWF numbers its ocean grids'
reference points 1 to 7 and names 0/191/1 and 0/191/2 on them, and since
#2256 D3 reads those from any center. Revisit D3 when a center publishes 3.101
data with coordinates in a different form, or a 0/191/1 on 3.101 that is not
positions. If DWD starts putting coordinates
in the data files, step 1 of D2 already covers it. When #1990 is taken up, D6
is the starting point, not a constraint to work around. If memory across many
open steps of one run becomes a complaint, the shared attached grid of D5 is
the next step.

## References

- WMO GRIB2 grid definition template 3.101, as reproduced by NCEP:
  <https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp3-101.shtml>
- eccodes `definitions/grib2/templates/template.3.101.def` and
  `localConcepts/ecmf/unstructuredGrid{Type,Subtype}.def` (2.45.0 source
  tree), and eccodes 2.34.1 `grib_ls` / `grib_dump -O` on the D2 files above.
- DWD open data, ICON-D2 parameters:
  <https://opendata.dwd.de/weather/nwp/v1/m/icon-d2/p/>, read 2026-12-11.
- DWD terms of use, "Re-use is permitted solely under the terms of the
  Creative Commons license BY 4.0":
  <https://www.dwd.de/EN/service/legal_notice/legal_notice_node.html>, linked
  from <https://opendata.dwd.de/README.txt>.
- #419 (this record, its scoping comment and owner decisions 1 to 4), epic
  #1984, #1985, #1986, #420, #1987, #1988, #1989, #1990, #1871 (npm enum
  growth), #574 (sibling rather than wrapper), #962 (grids aligned by label),
  #1072 (structured errors).
- ADR-0005, ADR-0006, ADR-0011, ADR-0018.
