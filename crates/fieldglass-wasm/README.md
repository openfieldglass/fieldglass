# fieldglass-wasm

This is the browser version of Fieldglass. It takes the same Rust code that
reads weather files for the VS Code extension and compiles it to WebAssembly, a
compact format browsers run a few times slower than native code. It's built
with wasm-bindgen for the `wasm32-unknown-unknown` target. Every call is
synchronous and it runs on a single thread, so it's meant to live inside a Web
Worker, a background thread a page starts so heavy work doesn't freeze it. It's
published to npm as
[`@fieldglass/wasm`](https://www.npmjs.com/package/@fieldglass/wasm).

If you're using it from a web page, the package's own
[README](npm/README.md) is the guide. It covers what it opens, the two
entries, drawing a field, reading part of a remote GRIB file, reading a window
of a Zarr store, memory and errors. This page is about building the module,
checking it, and measuring it.

This crate is a thin layer over [`fieldglass`](../fieldglass). It hands
typed arrays across to JavaScript, turns Rust errors into JavaScript ones,
passes each method through, and supplies the small piece of GLSL shader code a
page pastes in to color a field on the graphics card. Every decision about
what a field is gets made in `fieldglass`, which is why the browser and the VS
Code extension behave the same.

## Build

```sh
./build.sh web      # ES module for a browser  → pkg/web
./build.sh nodejs   # CommonJS for Node        → pkg/nodejs
./build.sh web --simd    # the +simd128 variant → pkg/web-simd
./build.sh web --no-opt  # skip wasm-opt
./build.sh web --features=fetchplan,zarr,bufr   # the full entry → pkg/web-fetchplan-zarr-bufr

./pack.sh           # the npm package, both entries → pkg/npm + a .tgz
```

`pack.sh` puts together what `release.yml` publishes as `@fieldglass/wasm`
when a `v*` tag is pushed. It's made from two web builds: the default entry,
and the full one, which goes in the package's `full/` directory. The version
number comes from the workspace `Cargo.toml`, never from an argument, so the
npm package can't drift out of step with the crates and the extension. The
committed `npm/package.json` carries a `0.0.0` placeholder. `pack.sh` stops
before packing if the committed file has any other number, and writes the
workspace version into the packed copy.

`pkg/` is where builds land. It's a build product, so git ignores it. Besides
Rust's `wasm32-unknown-unknown` target (`rustup target add
wasm32-unknown-unknown`), `build.sh` needs two tools installed:

- `wasm-bindgen`, at the same version as the `wasm-bindgen` crate the build
  resolved. The script checks this for you, because a mismatch doesn't fail
  the build. Instead it shows up later as a confusing "invalid schema version"
  error when the page imports the module. The script names the version it
  wants, and you can install it with
  `cargo install wasm-bindgen-cli --version <the version it names>`.
- `wasm-opt`, from [binaryen](https://github.com/WebAssembly/binaryen/releases).
  It shrinks the module with `-Oz`, and that step is part of what ships, so
  the sizes under Measured are the shrunk ones. `--no-opt` builds without it,
  but the result is then not the module that ships.

`pack.sh` also needs `python3` and `npm`.

`build.sh` runs `wasm-opt` with the target's own list of WebAssembly features,
read from `rustc --print cfg`. `wasm-opt`'s own defaults are narrower than the
target's, so a plain `wasm-opt -Oz` rejects every `memory.copy` instruction
rustc writes.

I don't use napi-rs's WebAssembly target. napi-rs only ships
loaders for `wasm32-wasip1-threads`, which needs the page to be cross-origin
isolated (served with the COOP and COEP headers) and brings about half a
megabyte of emnapi and WASI support code with it.

## Two entries

The package ships the module built two ways, and a page loads one of them:

| Import | Built with | What it has |
|---|---|---|
| `@fieldglass/wasm` | the default features | GRIB1, GRIB2 and NetCDF: open, decode, place, warp, paint, probe, contour, combine |
| `@fieldglass/wasm/full` | `--features=fetchplan,zarr,bufr` | all of that, plus the fetch planner, Zarr stores and BUFR reports with their code meanings |

Each entry has its own `.wasm` file and its own `.d.ts` type file, which
declares only what that entry has. Keeping `full` as its own import name also
means the two could be merged into one bundle without breaking an import of
either.

## One shape with the Node binding

The repository also has a Node binding, `fieldglass-napi`, which the VS Code
extension uses. It wraps the same `Session` in the same shape, so the calls
that open a file, describe it and decode it take the same arguments and mean
the same things in both. In either host, `open` takes a file's bytes and
returns a handle. The handle says what format the file is and what it holds,
which variables it leaves out or can't draw or decode, and whether two
messages make a pair of wind components. It decodes with `decode`,
`decodeSlice`, `decodeLine` and `decodeDisplay`, and you release it with
`close`.

`openStore` has the same name in both but takes a different input. It opens a
Zarr store from a directory path in Node, and from the objects a page has
fetched in the browser.

Each host also has calls the other doesn't, because each draws the map in a
different place. The browser module gives the page what it needs to draw the
map itself: values resampled for a GPU texture, colors and textures for a
shader, a CPU-painted fallback, the value at a latitude and longitude, and
contour lines to draw. Its `full` entry adds the fetch planner and the Zarr
window plan. The Node binding draws the map for the extension. It renders the
map, places coastlines, contours and arrows in the map's pixels, reads the
value under a pixel, and backs the metadata view, the CSV export and the
GRIB1 P1 edit.

`tools/check_js_api.py` keeps it that way. It holds the shared calls and each
host's own calls as data, with the reason each host-only call exists, and
checks each host's generated type file against them on its own. To see every
call side by side, run `python3 tools/check_js_api.py --table` from a checkout
of the repository. For exact signatures, read the generated `.d.ts` files.

`decodeSlice` and `decodeLine` each take one object: `{ variable, yDim, xDim,
sliceIndices }` and `{ variable, alongDim, sliceIndices }`. Here `variable` is
a position in `variables()`, and `sliceIndices` can be a plain `number[]`, a
`Uint32Array`, or a plain object keyed `"0"`, `"1"` and so on, which is the
form the Node binding receives a typed array in. Both refuse a key they don't
know.

Every call is synchronous. The names `load(source, { signal })` and
`<name>Async` are reserved for a planned async layer, so nothing uses them
yet. That layer adds calls without changing any: each synchronous call keeps
its name and behavior. In a browser it doesn't move the work off the calling
thread, so the module still belongs in a Worker.

## Checking it

I check the module several ways, from a real browser down to the installed
npm package.

`examples/smoke/` is the browser check. Run `./build.sh web`, serve the
repository root over HTTP, and open `/crates/fieldglass-wasm/examples/smoke/`.
The page decodes a committed file in a Worker and colors it twice: on the CPU
through `render()`, and on the graphics card through the exported shader. It
then reads the graphics card's pixels back with WebGL's `readPixels` and
compares the two. It passes when they differ by at most one color-table entry
where a value sits right on the edge between two entries.

`tests/node/package.mjs` installs the packed `.tgz` into a throwaway project
and decodes through what got installed. The other Node tests load
`pkg/nodejs/fieldglass_wasm.js` straight from its path, so on their own they
would still pass even if the `package.json` shipped none of it. Every Node
test runs on every pull request except `parity.mjs` and `range_hosts.mjs`,
which need the native addon built.

`tests/node/fetchplan.mjs` checks the fetch planner against the full entry
built for Node (`build.sh nodejs --features=fetchplan,zarr,bufr`, read from
`pkg/nodejs-fetchplan-zarr-bufr`). It plans one GFS field from a committed `.idx`
sidecar and checks the [`Range` header](https://www.rfc-editor.org/rfc/rfc9110.html#field.range) it makes. It checks the envelope of the
bytes that range fetched, and uses `verifyMessage` to check they really are the
field the sidecar line named. `verifyMessage` must refuse the record for
another level or another parameter, both for that GFS field and for a field
planned from a committed ECMWF index. Then it replays every answer the Rust
planner recorded in `crates/fieldglass/tests/fetch_plan_wire.json`.

`tests/node/zarr.mjs` checks Zarr stores against the same build. It opens the
committed [v2](https://zarr-specs.readthedocs.io/en/latest/v2/v2.0.html) (blosc) and [v3](https://zarr-specs.readthedocs.io/en/latest/v3/core/index.html) (zstd) window stores, with their rows in both
orders, starting from their metadata alone. It fetches the coordinate chunks,
then the chunks each plan names, and decodes each window from only those. The
rows, columns, chunks and values are checked against
`crates/fieldglass-zarr/tests/fixtures/windows_oracle.json`, which the fixture
script works out from the coordinates and reads back through xarray, and the
test fails if anything outside the plan gets fetched. It also checks that a
missing planned chunk throws and names it, and that a coordinate that can't
place the grid is named in the refusal.

The same test covers [sharded stores](https://zarr-specs.readthedocs.io/en/latest/v3/codecs/sharding-indexed/index.html), with the shard index at the end of the
shard (through blosc) and at the start (through zstd). It fetches each
shard's index by range, then the chunks inside it the plan names, and decodes
each window from those ranges alone. The ranges are checked against ones the
fixture script read with Python's `struct`, and the values against xarray's.

`tests/node/color_range.mjs` checks the rule both hosts follow for picking
the color range, over the committed GFS file. An empty field paints
transparent. Setting one end by hand takes the other end from the data. A
range that is upside down, zero wide or not a finite number is refused with
`e.code` and `e.rangeRefusal`. And the automatic range and contour levels
always come from the whole field, whatever part a warp shows.

`tests/node/parity.mjs` decodes the real sample files with both this build and
the native Node addon, and compares every value that's present. It only runs
locally, because it needs `samples/` (which git ignores, and
`tools/fetch_samples.sh` downloads) and a built addon. If either is missing it
fails loudly rather than skipping, because a check that passes by comparing
nothing is worse than no check at all.

## Measured

A check prints both sets of numbers below on every pull request, but only the
bundle size is a gate. CI's `Bundle-size gate` step
(`tools/check_wasm_bundle_size.py`) fails when a build drifts more than 5% from
the table in either direction. The decode counts below come from the
performance harness, which gates them in `docs/performance.md`; this table is
copied from there when a release is prepared. Read the bundle sizes for their
overall shape, since they depend a little on the machine that built them.

### Bundle

These sizes are of `build.sh web` (wasm-bindgen, then `wasm-opt -Oz`),
gzipped, which is what a browser actually downloads.

<!-- checked by tools/check_wasm_bundle_size.py -->

| Build | `.wasm` bytes | gzipped bytes | Size (raw / gzipped) |
|---|---:|---:|---:|
| baseline | 3,247,747 | 1,285,929 | 3.25 MB / 1.29 MB |
| `+simd128` | 3,221,041 | 1,278,589 | 3.22 MB / 1.28 MB |
| full | 4,744,283 | 1,844,906 | 4.74 MB / 1.84 MB |

These are 0.6.2's figures. Since 0.6.0, the first release with this package,
the baseline build has grown from 1.69 MB to 2.15 MB (27%), or from 0.66 MB to
0.84 MB gzipped, and the full build from 2.29 MB to 2.77 MB (21%), or from
0.90 MB to 1.09 MB gzipped. About 0.37 MB of that came in 0.6.2, with the move
to rust-j2k 0.4.0 and then 0.5.0. The other 0.09 MB came in 0.6.1, with the
NetCDF-4 reader's string attributes and the GRIB1 and GRIB2 forecast text.

When to re-record: CI's `wasm` job prints each build's measured size, and
how far it has drifted from these figures, in its run summary. A pull request
re-records the table when that drift reads above 1.0% for either build. The
release prep pull request re-records it every time, so the figures match CI
at each release and a run of small increases shows up in one diff
(RELEASING.md §1). Either way, copy the measured `.wasm` and gzipped columns
from the summary into the table, and say in the pull request what moved.
Don't record from a local build: its toolchain differs from CI's, and a local
build has come out about 1.1% larger in raw bytes. CI builds with one pinned
Rust release, the one the npm package is published with, so a new Rust
release doesn't move the figures. The pull request that moves the pin reads
the drift and re-records the table if it's above 1.0%.

Here's what goes into those figures:

- All three default decoders. NetCDF is the expensive one. When it joined the
  browser build it added about 30% raw and 33% gzipped, because it brings a
  whole container format with it: the [HDF5](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html) object model and its filter
  pipeline, and the half of the API that reads variables. The umbrella
  crate's per-format features already make a GRIB-only module buildable for a
  page that wants to leave NetCDF out.
- Tables, not only code. Every ECMWF GRIB1 local parameter table (2,255 entries
  of names and units) took about 157 KB raw and 42 KB gzipped, which grew the
  gzipped module by 7.9% when they were added. The WMO and common code tables
  that name a message's center, sub-center, discipline and data type took about
  33 KB raw and 15 KB gzipped, a 2.9% gzipped growth when they were added. The
  format crates have no feature to leave them out.
- The `full` row adds the fetch planner and Zarr stores, about 29% above the
  baseline, raw and gzipped.

When I chose a second entry over putting everything in the default, I
measured the full entry's cost locally (rustc 1.98, wasm-bindgen 0.2.129,
binaryen 132, `build.sh web`, gzip level 9 as the gate measures it):

| Build (local) | `.wasm` bytes | gzipped bytes | gzipped vs default |
|---|---:|---:|---:|
| default | 1,627,492 | 632,104 | |
| `--features=zarr` | 1,859,338 | 738,550 | +106,446 (+16.8%) |
| `--features=fetchplan` | 1,920,568 | 749,553 | +117,449 (+18.6%) |
| `--features=fetchplan,zarr` | 2,092,532 | 817,175 | +185,071 (+29.3%) |
| a Zarr-only module (`zarr`, `render`, `analysis`; no GRIB or NetCDF) | 639,242 | 280,935 | a page loads it as well as, or instead of, the default |

Zarr adds the store reader, its metadata parser and `serde_json`, blosc with
LZ4 and BloscLZ, and [sharding](https://zarr-specs.readthedocs.io/en/latest/v3/codecs/sharding-indexed/index.html). zstd and DEFLATE are already in the default
build for NetCDF. Next to `fetchplan`, which already brings `serde_json`, it
adds 67,622 gzipped bytes rather than 106,446.

Two things are worth knowing before you try to make it smaller:

- `wasm-opt -Oz` makes the raw file smaller but the download bigger. Measured
  before NetCDF joined, it took the module from 1,342,887 to 1,262,479 bytes
  (−6.0%), but from 489,627 to 501,678 gzipped (+2.5%). Its size passes swap
  repeated code for more compact encodings, and gzip was already squeezing
  out that repetition. I keep it on because the time a browser spends
  parsing and starting the module follows the raw size, but the download size
  alone doesn't argue for `-Oz`. The trade looked the same once NetCDF was
  added, at −5.2% raw and +1.9% gzipped.
- `+simd128` (WebAssembly's instructions for doing the same math on several
  numbers at once) saves about 21 KB raw on the table above and buys nothing
  measurable in speed (see below). The decoders spend their time unpacking
  bits in loops whose branches depend on the data, not on the
  one-number-per-lane arithmetic the compiler can speed up that way. And the
  standard library isn't rebuilt with it unless you use `-Zbuild-std`.

### Decode

Each decode is counted rather than timed. The native column is the
instructions the native release build runs (Callgrind), and the wasm column is
the wasm instructions the same decode runs, counted by Wasmtime's fuel meter,
in a wasm32 build compiled like this one. Both are for a 1° global field, and
neither depends on how busy the machine is. A wasm instruction and an x86-64
instruction are different units, so the last column is how much more work the
wasm build does, not how much slower it runs.

<!-- perf-fuel:readme:begin — regenerate with FIELDGLASS_PERF_FUEL=readme (see docs/performance.md) -->
| Decode | Cells | native instructions | wasm fuel | wasm / native |
|---|---:|---:|---:|---:|
| GRIB2, [CCSDS](https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp5-42.shtml) (`grib2-5.42-L/decode`) | 65,160 | 9,742,453 | 26,565,805 | 2.73× |
| GRIB2, [complex packing with spatial differencing](https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp5-3.shtml) (`grib2-5.3-L/decode`) | 65,160 | 14,738,700 | 36,354,437 | 2.47× |
| GRIB2, [JPEG 2000](https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp5-40.shtml) (`grib2-5.40-L/decode`) | 65,160 | 30,606,733 | 87,028,518 | 2.84× |
| NetCDF-4, zlib and shuffle, one time step (`netcdf4-zlib-L/slice`) | 65,160 | 16,876,883 | 57,825,178 | 3.43× |
<!-- perf-fuel:readme:end -->

The wasm build runs 2.5 to 3.5 times as many instructions as the native one
for these decodes. Only a browser can measure speed in a browser, so wall time
stays in the harness's report (`run.sh --report`), not here. `+simd128` moves
wall time by less than its run-to-run spread.

To reproduce:

```sh
crates/fieldglass-perf/run.sh --only fuel
```

To refresh this table from `docs/performance.md`:

```sh
FIELDGLASS_PERF_FUEL=readme \
FIELDGLASS_PERF_DOC=docs/performance.md \
FIELDGLASS_PERF_README=crates/fieldglass-wasm/README.md \
cargo run --release --manifest-path crates/fieldglass-perf/Cargo.toml --bin fuel
```

## What it doesn't do

It doesn't use threads. The module is single-threaded by design, because
sharing memory between threads needs the page to be cross-origin isolated
(served with the COOP and COEP headers).

It doesn't turn on `+simd128`. That build is measured above, and it buys
nothing here.

## License

MIT OR Apache-2.0.
