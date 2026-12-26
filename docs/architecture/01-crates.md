# Architecture — Level 1: crates

Twelve crates in the workspace, one flow: a format crate parses its container and hands `core` the
same decoded field (`Vec<Option<f64>>` + grid geometry); `core` projects, warps,
and renders it; a host binds the result to its language. `fieldglass-core` owns
the shared traits and geometry and depends on nothing else in the workspace.

Both hosts bind `fieldglass`, the host-neutral umbrella, and neither names any
other workspace crate. `fieldglass-wasm` never did. `fieldglass-napi` named the
format crates until #726: #572 moved its display half — warp, probe, contours,
overlays and CSV — onto `fieldglass`, #662 its NetCDF path, and #726 the GRIB
handles, which now hold a `Session` rather than a reader. It named
`fieldglass-core` until #574 removed that edge: the addon now renders on the
geometry the umbrella placed, and the extension lists messages through the
API's own `MessageInfo` rather than a DTO of the addon's. That is
[ADR-0006](../decisions/0006-hosts-are-bindings-over-a-plain-data-api.md)
decision 1 met rather than approached.

```mermaid
flowchart TD
    napi["fieldglass-napi<br/><i>N-API boundary (Node addon)</i>"]
    wasm["fieldglass-wasm<br/><i>wasm-bindgen façade (browser)</i>"]
    fieldglass["fieldglass<br/><i>Session, plain-data API types, shader, conformance suite</i>"]
    grib1["fieldglass-grib1<br/><i>GRIB1 decode</i>"]
    grib2["fieldglass-grib2<br/><i>GRIB2 decode</i>"]
    netcdf["fieldglass-netcdf<br/><i>NetCDF classic + NetCDF-4 / HDF5</i>"]
    core["fieldglass-core<br/><i>traits, GridGeometry, projection, warp, overlay, Palette</i>"]
    fetchplan["fieldglass-fetchplan<br/><i>manifests in, chunk plan out; no I/O, no clock</i>"]
    zarr["fieldglass-zarr<br/><i>array metadata + chunk codecs, decode only, no I/O</i>"]
    aec["fieldglass-aec<br/><i>CCSDS 121.0 (AEC) decoder; no workspace dependencies</i>"]
    geotiff["fieldglass-geotiff<br/><i>TIFF / BigTIFF / GeoTIFF structure and block decode, codecs behind a feature</i>"]
    bufr["fieldglass-bufr<br/><i>WMO BUFR message scan, sections 0 to 3, descriptor expansion, decode of uncompressed and compressed messages, and tables B, C, D and code tables</i>"]

    wasm --> fieldglass
    fieldglass --> grib1
    fieldglass --> grib2
    fieldglass --> netcdf
    fieldglass --> zarr
    fieldglass --> geotiff
    fieldglass --> bufr
    fieldglass --> core
    fieldglass --> fetchplan
    napi --> fieldglass
    fetchplan --> core
    fetchplan --> zarr
    zarr --> core
    grib1 --> core
    grib2 --> core
    grib2 --> aec
    netcdf --> core
    netcdf --> aec
    geotiff --> core
    bufr --> core
```

**No host has an edge to any crate but the umbrella.** A host is a binding
over `fieldglass` (ADR-0006 decision 1), so the umbrella is what decides the
surface a host may use. `fieldglass-napi` had three edges to decoders and
reached NetCDF twice over — once through the umbrella and once directly, the
divergence #662 named — and kept one to `fieldglass-core` until #574. What a host
needs beyond `Session` now comes through the umbrella too: `fieldglass::netcdf`
for a file's own metadata, `fieldglass::grib1` for the one edit a read-only
session has no shape for, and the geometry types, format detection and unit
typesetting it re-exports at its root. `tools/check_host_dependencies.py` holds
this at zero over the whole workspace set and fails for any unlisted edge,
dev-dependencies included, so this drawing cannot drift from the manifests.

**Why it stays decoupled:** no format crate depends on another, and nothing
below a host depends on a host. A new decode path lands inside one format crate
and reuses `core`'s projection, warp, and overlay through the decoded field and
grid geometry, so it never ripples outward. Reprojection keys on grid type and
spacing alone, so a new field works the moment it decodes.

**Why a format crate re-exports the `core` types it names.** Depending on
`fieldglass-grib1` alone has to be enough to *use* it, and every fallible call
it makes returns `fieldglass_core::FieldglassError`. If the crate does not
re-export that name, a consumer has to add `fieldglass-core` to their own
manifest to write a `match` — and a manifest line written for one type is
written without `default-features = false`, which unifies `render` and `fs`
back on for everything in the graph, the browser included. So each format crate
re-exports exactly the `core` names that appear in its own public signatures.
For example: the error type in all five; `GridGeometry` for the two GRIB
crates' `From` impls; `ByteRange` / `ByteSource` for the byte-access seam; in
`grib2`, the three parameter structs a [§3 template](https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_sect3.shtml) hands back by value
(`LambertAzimuthalParams`, `TransverseMercatorParams`, `GeostationaryParams`);
and, in `netcdf` and `zarr`, the array-model types (`ArraySource`, `Group`,
`LeftOut`) their readers present.
The rule is *its own signatures*, not "whatever seems useful" — a re-export of
something the crate does not itself hand back is core's API surface leaking
through a second door, and `GridGeometry`'s own payload structs are the line:
they are core's API, reached by destructuring rather than by name.
`tests/crate-independence` is a package that depends on the five format crates
and deliberately not on `core`, so the rule is checked by `cargo test
--workspace` rather than remembered. That package catches a re-export that is
*removed*; `tools/check_format_crate_reexports.py` (pre-commit) catches one that
is never *added*, by reading each crate's own public signatures — `pub fn`
headers, public fields, enum payloads, trait items and `impl … for …` headers,
which is how `GridGeometry` enters both GRIB crates — and asking whether every
`fieldglass_core` name in them can be spelled from the format crate alone. Its
`ALLOWED_UNEXPORTED` list is where an exception has to be written down.

**The documented surface is a claim as well, and it is narrower than the
feature gates.** `fieldglass-core`'s crate documentation names the parsing
surface the format crates consume, module by module, and its README says the
same thing again for a crates.io reader. The pre-commit hook
`cargo-clippy-format-crates-parsing-only` proves the four format crates use
nothing *gated*, which is the weaker property: an **ungated** module missing
from the list can be used freely with every gate green. Both directions had
drifted by the time anyone measured — `lead_time` arrived with the shared
forecast-lead rules
([#545](https://github.com/openfieldglass/fieldglass/issues/545)), is called
by both GRIB libraries and was on neither list; `detect` was on both lists and
named by no library at all, `detect_format` having no caller anywhere in the
workspace ([#558](https://github.com/openfieldglass/fieldglass/issues/558)). So
`tools/check_parsing_surface.py` (pre-commit) holds the two copies and the code
to one set, by equality rather than containment: containment is what lets an
entry go stale, which is the half `detect` was. Each copy is delimited by
`parsing-surface` HTML comments, invisible in rustdoc and on crates.io, and a
region that has gone missing is a failure rather than an empty list that matches
nothing. The measurement is over the format crates' **libraries**, and that is
forced rather than chosen: their test targets name `contour`, which is behind
the `analysis` feature, so counting tests would put a gated module into the
documented surface, a list that exists to name only ungated modules. A
`#[cfg(test)] mod` inside `src/` compiles with those same dev-dependency
features and is excluded for the same reason.

**A manifest is a claim about the crate too, and cargo checks nothing about
it.** A declared dependency nothing uses resolves, compiles, links and reports
success, so it passes `cargo clippy -D warnings`, `cargo test --workspace`,
`cargo deny check` and the six-target cross-compile alike — which is how
`serde` sat in all three format crates, and `thiserror` in `fieldglass-grib1`,
until [#538](https://github.com/openfieldglass/fieldglass/issues/538). For a
published crate that is a statement about what it needs, made to the reader who
audits and vendors it, and it widens the advisory and license surface
`cargo deny` holds the project to for nothing.
`tools/check_unused_dependencies.py` (pre-commit) asserts that every dependency
key of every package — including the eight `crates/*/fuzz` crates,
`fieldglass-verify` and `fieldglass-perf`, which are their own workspaces and
which no `--workspace` command ever sees — is spelled as an identifier in that
package's own `.rs` files, with comments and string literals stripped first,
because this repo names its dependencies in prose far more often than a grep can
tell apart from a use. Its `SKIPPED` map is where an exception is written down.
It deliberately does not check which *table* a dependency sits in: a normal
dependency used only from `tests/` is a real cost, but
`tests/crate-independence` is that shape on purpose, so the rule would need an
exception on the only package it fires on.

**The conformance suite is part of the API, not of any host.** ADR-0006
decision 3 puts the fixtures and expected outputs in `fieldglass`, as data, and
has each host run its own binding through them; `crates/fieldglass/conformance/suite.json`
is that data and `fieldglass::conformance` (feature `conformance`, off by
default and on for the crate's own tests, #927) is the runner's machinery —
the case list, the observation each operation produces, and the comparator. Three runners replay it:
`crates/fieldglass/tests/conformance.rs` over `Session` (native, and
`wasm32-wasip1` in CI), `fieldglass-napi`'s `conformance_host` module over the
napi handles, and `crates/fieldglass-wasm/tests/node/conformance.mjs` over the
built browser bundle from Node. The third is the one that exercises a
*binding's* own work — serde-wasm-bindgen conversion, the typed arrays, the
`e.code` error mapping — and it is a CI step in the wasm job, not a manual
check.

Two rules that follow from the same record are checked beside it.
`crates/fieldglass/tests/api_rules.rs` holds every public type in the API
modules to ADR-0006 decision 2 (no generics or lifetimes, contiguous values
plus a `u8` mask, `#[non_exhaustive]`, the serde and schema derives, a stated
`rename_all`), reading the crate's own source through `include_str!` so a type
added without being classified fails rather than going unchecked, and rejecting
a deliberately non-conforming type beside it so the gate is known to be
connected. `tools/check_host_types.py` (pre-commit) is the other half of #464's
acceptance — no function outside a host crate takes a host DTO or returns a
host error type — which Rust cannot assert from inside the crate that would
have the dependency.

**One schema, two sets of declarations (#574).** The wire types are also
written out as a JSON Schema, `crates/fieldglass/schema/api.schema.json`, which
`api_rules.rs` holds to the Rust types: returned types in `schemars`' serialize
contract, the option types a host sends in its deserialize contract.
`tools/gen_api_declarations.py` turns that file into the TypeScript both hosts
ship, `extension/src/api.generated.ts` for the addon and
`crates/fieldglass-wasm/src/api.generated.d.ts`, which the browser host embeds in
wasm-bindgen's `.d.ts`. The browser's declarations are split by feature
(`api.fetchplan.generated.d.ts`, `api.zarr.generated.d.ts`, embedded only in a
build with that feature), along the root lists the schema records, so the
default package entry declares no planner or Zarr type (#1158). Both hosts put the same bytes on the wire: every key of
a returned object present, `null` for a Rust `None` (serde-wasm-bindgen with
`serialize_missing_as_null`, and napi's `serde_json::Value` conversion), so an
optional field is declared `T | null`. The `api-declarations` pre-commit hook
fails when either file differs from what the schema generates. The addon's own
returned `#[napi(object)]` types keep the same contract: the ones with an
`Option` field (`VariableMeta`, `DatasetMeta`, `RenderedGrid`,
`ProjectedVectors`, `LineResult`, `ProbeResult`) are marked `use_nullable =
true`, so napi writes `null` and declares `T | null`, and
`tools/check_native_declarations.py` holds `native.ts` to what napi generates
and refuses a returned object that leaves a key out. Only the objects the
extension sends rather than receives (`RenderOptions`, `ContourSpacing`,
`VectorPair`) keep optional keys. `api_rules.rs` refuses `skip_serializing` on
any API type for the same reason (#574).

**Why `fieldglass` takes `core` with `default-features = false`.** It sits
between every host and `core`, so taking core's defaults there would re-enable
them for the browser by feature unification, and the wasm bundle would carry
`detect_format`'s `std::fs` — dead weight on a target with no filesystem. It
forwards the two optional surfaces it does want, `render` and `analysis`,
through features of its own (#552) rather than pinning them on the dependency,
so a host can decline one; `fs` is not forwarded at all, because ADR-0005 hands
every host bytes rather than a path.

**The umbrella's features, and what each is for.** `grib1`, `grib2`,
`netcdf` and `zarr` make the decoders optional, since a decoder carries its own
codecs — PNG and JPEG 2000 arrive with GRIB2, AEC with GRIB2 and NetCDF, the
HDF5 object model and its [filter pipeline](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsubsec_fmt3_dataobject_hdr_msg_filter) with NetCDF, and `miniz_oxide` and
`ruzstd` with Zarr — and a build that never opens that container should not
link them: `grib1,render` resolves 12 crates against the default 34.
`Session` has one `Reader` variant per reader: GRIB1, GRIB2, and one `Arrays`
arm that NetCDF and Zarr share. `lib.rs` refuses a build with none of the
four format features, so every dispatch stays exhaustive; `detect_from_bytes` is
never gated, because "this is GRIB1 and I cannot read it" is a different answer
from "I do not know what this is". `render` and `analysis` are independent of
each other — a values-first host wants contours without the painter — and
`render::contour_polylines`, which traces isolines and then projects them, is
the one member that needs both. `view` (#1528, ADR-0023) adds the
`ViewSpec` document and the PNG chunk that carries one; it turns on both,
since a view names a projection and a combine op, and `serde_json` to read
one. The Node addon names it and the browser module does not yet.
`conformance` turns on `grib1`, `grib2`, `netcdf`, `render`, `analysis` and
`view`, because the suite is one recorded
expectation per case over the three formats it has cases for (it has no Zarr
cases, so it leaves `zarr` off) and both surfaces, and a partial build would
have to skip cases to run at all. None of this is visible to `--workspace`,
where `fieldglass-napi`'s request unifies every feature back on; the
`cargo-clippy-umbrella-features` and `cargo-doc-umbrella-features` hooks build
the reduced sets instead.

`fs` is still not forwarded, and #552 deliberately did not add it: the
umbrella does not re-export `detect_format`, so an `fs` feature here would turn
on a `core` surface no consumer of *this* crate can reach.
`planned/01-crates.md` keeps it that way. A CLI (#254) or PyO3 consumer that
starts from a path names `fieldglass-core` itself.

`fieldglass` depends on `fieldglass-netcdf` since #662, behind a `netcdf`
feature like the two GRIB ones, and on `fieldglass-zarr` since #704, behind a
`zarr` feature. Both are containers of named arrays, and `Session` holds either
as the `ArraySource` its reader presents, through one `Arrays` arm; the [CF](https://cfconventions.org/cf-conventions/cf-conventions.html)
rules that list the variables and place a slice are `fieldglass-core`'s
(`core::cf`). Both hosts use `default-features = false`. The addon names
`zarr` and opens a store directory with `openStore`; the browser module takes
it only in its `@fieldglass/wasm/full` entry, so the default bundle doesn't
pay for it (#659).

**`fieldglass-geotiff` has no edge but `core`, and the umbrella is the one
crate that depends on it.** It reads a TIFF's structure: the IFD chain, every tag, and the
address of every strip and tile, recorded so a later range plan needs no
second parse (ADR-0005 decision 4). It decodes strips and tiles too (#1977),
with `miniz_oxide`, `ruzstd` and `weezl` behind a default-on `codecs`
feature, the Zarr crate's pattern: without it `cargo tree` shows only
`core`, and only uncompressed blocks decode. It reads the GeoKeys and places
the image (#1979) through `core`'s `projection::raster_geometry`, the
function CF grid mappings go through, with an EPSG table generated into its
own `src/` by `tools/gen_epsg_table.py`: the table is a GeoTIFF reader's
need, so it adds nothing to `core`. It presents its images as `core`'s
`ArraySource` (#1980), and the umbrella's `geotiff` feature opens it in
`Session` through the `Arrays` arm, detected from the bytes like a NetCDF
file. Both hosts name the feature: the addon opens a GeoTIFF with `open` and
holds it in the handle a Zarr store uses (the extension draws it through the
slice panel a NetCDF variable uses), and the browser module's default
entry carries it, since its DEFLATE and Zstandard decoders are NetCDF's
already.

**`fieldglass-bufr` depends on `core` alone, and the umbrella is the one
crate that depends on it.**
Its reader (#1994) scans a source for messages through `ByteSource`, reads
sections 0 to 3 and expands each message's descriptors through Table D. It
holds the WMO BUFR tables (#1993), generated by
`tools/gen_wmo_bufr_tables.py`: Tables B, C and D in a `wmo-tables` feature,
which the reader needs and so sits behind, and the code and flag tables in
`code-tables`, both on by default, with every Table B and Table D lookup keyed
by the master table version a message names
([ADR-0020](../decisions/0020-bufr-reads-as-features-and-reports.md) decision
2). DWD's and ECMWF's local tables (#2054), generated by
`tools/gen_bufr_local_tables.py`, sit in `wmo-tables` too, and the reader
applies a file's own DX tables messages (data category 11) to the messages
after them. Tables are compiled-in data, so they add no dependency, and
`cargo tree -p fieldglass-bufr` shows only `core`. It decodes section 4 of an
uncompressed message one subset at a time (#1995), through the same operator
state the expansion checks the descriptors with, and of a compressed message
(#1996). The umbrella takes the crate behind a `bufr` feature (#1997), off by
default, with `default-features = false` and both table features named, and
opens a BUFR file in `Session` through its own `Bufr` arm, addressed by
features rather than messages or variables. The addon turns the feature on,
and the browser module only in its `@fieldglass/wasm/full` entry, since the
tables are large.

**`grib2 --> aec` and `netcdf --> aec` are codec edges, not format crates
depending on another.**
`fieldglass-aec` is a codec crate, not a reader, and depends on no workspace
crate ([ADR-0012](../decisions/0012-own-the-aec-decoder.md)). It carries the
decoder, the libsz-compatible szip layer (`sz`) and a conformance corpus from a
pinned libaec.
`fieldglass-grib2` decodes [template 5.42](https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp5-42.shtml) with it (#762). `fieldglass-aec`'s
only dependency, `thiserror`, already reaches the reader through `core`, so a
GRIB2-only consumer links one crate more and nothing else.
`fieldglass-netcdf` decodes the HDF5 szip filter with its `sz` layer (#421)
and keeps HDF5's own framing, the `cd_values` order and the chunk's size
prefix, in `hdf5/filter.rs`. A NetCDF-only consumer likewise links one crate
more.

**`fetchplan --> zarr` is the one edge that looks like a rule being broken and
is not.** `fieldglass-fetchplan` says it depends on no format crate, and it now
depends on one. The rule was about *weight* — a planner that linked a decoder
would drag that decoder's codecs into a host that only wanted to know which
bytes to ask for — and since #686 the weight is behind `fieldglass-zarr`'s
`codecs` feature, which the planner declines. What it takes is the one reader of
an array's metadata document, which it was otherwise writing a second time with
a second vocabulary for refusing the same things. The check is the tree:
`cargo tree -p fieldglass-fetchplan` carries neither `miniz_oxide` nor `ruzstd`.
The codecs reach that crate only through `dev-dependencies`, where the seam test
needs them.

See [`planned/01-crates.md`](planned/01-crates.md) for where this is going:
the workspace described as layers under
[ADR-0010](../decisions/0010-a-common-array-model-and-containers-as-drivers.md)
— a common array model in `core` (#677, #678), `ObjectSource` beside
`ByteSource` (#680), the Zarr store walker (#658) and its host wiring (#659),
and `fetchplan` reshaped to manifests in, chunk plan out (#685).
