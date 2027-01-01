# Planned, level 4: hosts

This is a new level. The checked diagrams stop at the host crates. This one
shows what each host does around the Rust, which is where the interesting
design is.

## Who does what

ADR-0005 fixes the split: the host fetches and owns memory, and Rust is a pure
function of bytes. ADR-0006 fixes what a host is: a binding over
`fieldglass::Session` that writes by hand only the buffer handoff and the
error mapping. Both hosts follow both, but they differ in what they cache and
in how a file arrives.

```mermaid
flowchart LR
    subgraph vscode["VS Code extension (today)"]
        fs["workspace.fs.readFile"] --> nb["napi handle<br/>reader + decode cache"]
        nb --> canvas["RGBA → canvas<br/>overlays, probe, contours"]
    end
    subgraph browser["fieldglass-app (planned, milestone 11)"]
        cat["sources.json<br/>(catalog is data)"] --> plan["fetchplan in wasm, built behind a feature (#1081)<br/>.idx → ranges + expect"]
        cat --> zplan["Zarr windows in wasm, built behind a feature (#1083)<br/>store metadata → chunk keys"]
        plan --> fetch["fetch() with Range<br/>public bucket, CORS"]
        zplan --> fetch
        fetch --> wb["wasm handle<br/>no cache"]
        wb --> gpu["values + mask textures<br/>+ Palette LUT texture<br/>shipped shader snippet"]
        wb -. CPU fallback .-> canvas2["RGBA → canvas"]
    end
    classDef planned stroke-dasharray: 6 4
    class cat,fetch,gpu,canvas2 planned
```

## One JavaScript API

The two JavaScript hosts bind `Session` in one shape (#1073). Each exports a
`Handle` from `open(bytes)`, for a GRIB or NetCDF file, or from `openStore(…)`,
for a Zarr store (a directory in Node, the fetched objects in the browser). An
operation both hosts have is spelled the same way and takes the same arguments
in both: the camelCase of its `Session` name.

| | both hosts |
|---|---|
| open | `open(bytes)`, `openStore(…)`, `combineOps()` |
| ask first | `format()`, `addressing()` |
| list | `count()`, `message(index)`, `messageListing(index)`, `variables()`, `dimensions()`, `leftOut()`, `undrawable()`, `undecodable()` |
| ask about a pair | `vectorPairing(u, v)`, `vectorMismatch(u, v)` |
| decode | `decode(index, { dtype })`, `decodeSlice({ variable, yDim, xDim, selection }, { dtype })`, `decodeLine({ variable, alongDim, selection }, { dtype })`, `decodeDisplay(index, { reduction, dtype })` |
| read reports (BUFR, #1997) | `reportMessages()`, `report(message, subset)`, `reportElements()`, `featureTypes()`, `points({ element, message })` |
| release | `close()`, which is also `[Symbol.dispose]`, so `using` works |
| stop the async calls | `abortCalls(reason?)` |

The return types are each host's own, because the bulk buffers are (ADR-0006
decision 1). Beyond the table, the browser module has the GPU path (`warp`,
`palette`, `shaderValues`, …) over fields the page holds. The addon has the
extension's map pipeline (`renderGrid`, `probePixel`, `projectContours`, …)
over a memo, addressed by a target: a message index, a slice, or
`{ a, b, op }`. Arrows are the one drawing both hosts take the same request
for: a `VectorPair` `{ u, v, over?, spacing?, componentFrame? }`, which the
browser's `vectorsLonLat` answers in degrees and the addon's `projectVectors`
in raster pixels, both through `Session::resolve_vector_pair`'s checks
(#2201). No name means two operations. The browser's `probe` reads a
point of a field, so the addon's pixel read is `probePixel`. Arguments are
objects rather than positional runs, parameters are camelCase, bytes cross as
`Uint8Array`, and no Rust doc link reaches either `.d.ts`.
`tools/check_js_api.py` holds each host's generated declarations to this in
CI.

### Synchronous, with async twins beside it

The bytes-in path stays the main one (ADR-0005), and fieldglass-app uses it.
The async layer (#1085) only adds to it:

* `<name>Async(…the same arguments, asyncOptions?)` beside each long call,
  resolving to what the synchronous call returns and rejecting with what it
  throws. `asyncOptions` is `{ signal?: AbortSignal }` (`AsyncOptions`), and
  any other key is refused as `invalid_option`.
* `load(source, { signal })`, beside `open(bytes)`: the fetch done by the
  library, resolving to the same `Handle`. Still reserved, and not built.

Both hosts' twins keep one contract, stated on each host's `AsyncOptions`
(#2261), and it promises nothing a browser host that moved the work into a
Worker could not keep. A twin reads its arguments when it is called, and a
refusal rejects rather than throws; an exception from the caller's own getter
or proxy may be thrown rather than turned into a rejection. The contract
covers arguments, not the object a method is called on. `{ signal }` follows
the WHATWG standard: an already-aborted signal rejects at once with
`signal.reason` before any other argument is refused, and an abort after the
call returns, before it settles, rejects with `signal.reason`; work not yet
started never runs, and work already started may stop early. Once the signal
has passed as an `AbortSignal`, a value its own `aborted` or `reason` getter or
its `addEventListener` throws as the call starts rejects the call with that
value, on both hosts (#2356). When the promise settles is up to the host. `close()` does not stop a call already made
(#2288): a call made before `close()` of its handle, or of an object it was
handed, settles as it would have, and the memory goes once it has; a call
made after rejects with `closed`. The convention is Node's
`FileHandle.close()` and IndexedDB's `close()`. `abortCalls(reason?)` on the
handle is the "stop now": every call made on it that has not settled rejects
with `reason`, or the `AbortError` that `AbortController.abort()` gives, as
an abort of its own signal would, unless that signal aborted first. The
handle stays open, and it works before or after `close()`. It is a method of
its own rather than an option of `close()`, since `[Symbol.dispose]` is
`close()` and takes none, and it leaves the handle usable. The browser
module's one exception: a value
wasm-bindgen converts itself (a handle or field handle freed or not one, a
number argument that can't be converted to a number) may throw rather than
reject. `levels` is the method's own to read, after `asyncOptions`, so one it
can't read rejects (#2276). `tools/check_js_api.py` holds
each twin's arguments to its synchronous call's, with `asyncOptions` last, and
still fails `load` and any `*Async` name without a synchronous twin.

The two hosts differ in what an abort can reach. In the addon a twin runs as
a napi `AsyncTask` on a libuv pool thread, on the handle the host opened, so
no file is opened or held twice: `decodeAsync`, `decodeSliceAsync`,
`decodeLineAsync`, `decodeLineCombinedAsync`, `decodeDisplayAsync`,
`renderGridAsync`, `renderDisplayGridAsync`, `projectOverlayAsync`,
`projectContoursAsync`, `projectVectorsAsync`, `probePixelAsync`,
`zonalMeanAsync` and `exportCsvAsync`, and for BUFR `reportMessagesAsync`,
`reportAsync`, `reportElementsAsync`, `featureTypesAsync` and `pointsAsync`.
The station map's two module functions have twins as well,
`pointsMapAsync` and `projectPointsOverlayAsync`; they read no file and copy
their points when called. So does `validateGrib2` (#2267):
`validateGrib2Async` copies its bytes when called. The handle holds its container behind
an `Arc<RwLock<…>>`, and a call takes the read lock once. `close` lets go
of the handle's share at once, and the call in flight keeps its own and
settles with its answer.
Each call made on the handle is on the handle's list of calls until its task
is dropped; `abortCalls` sets the flag of each and records an aborted signal
holding its reason, which the call rejects with unless its own signal
recorded its abort first.
`attachGrid` and `attachGridFile`, the one writer, throw with `code: "busy"`
while any call holds a share of the container: one made on the handle, until
its task is dropped, or one handed it as `fileB`, until its work ends
(#2329). The extension calls them only between calls (`OffThread.between`). The arguments are read on the host's thread as
the synchronous method reads them, and a refusal rejects with the fields the
synchronous call throws. An abort sets a `fieldglass_core::cancel` flag the
Rust work runs under: every format's decode checks it once a row, chunk,
record, tile or strip, the warp, contour, arrow, zonal mean and CSV loops
once a row, a BUFR read once a message, and a GRIB2 validation once a field
as well as inside each decode, so the work stops soon after. The promise then rejects with
`signal.reason`, once the work has stopped. napi itself cancels only work
that has not started, which is why the flag is needed. The addon uses its own
`abort` listener rather than napi-rs's `AbortSignal`, which replaces
`signal.onabort` and rejects with an error of its own.

In the browser module the work runs on the page's one thread and can't be
interrupted once started. A twin is an ordinary method that returns a
promise, so it reads everything before it returns: first the parameters
wasm-bindgen converts itself (a field handle, an index; a freed field throws
there, synchronously, whatever the signal), then `asyncOptions`, where an
aborted signal rejects with `signal.reason`, then `levels` and the option and
request objects, as the synchronous method reads them. It
then waits one turn of the event loop and runs the call; an abort before the
work starts rejects with `signal.reason` and the work never runs. Once
started the work runs to its end, since no abort can land while it runs on
the page's thread; that is how this host keeps the contract today, not part
of it. Its twins are `decodeAsync`,
`decodeSliceAsync`, `decodeLineAsync`, `decodeDisplayAsync`, `warpAsync`,
`warpDisplayAsync`, `renderAsync`, `renderDisplayAsync`, `contoursAsync`,
`contoursLonLatAsync` and `vectorsLonLatAsync`, the module function
`validateGrib2Async`, and in the full entry
`decodeWindowAsync` and the five BUFR reads' twins. The handle and each
field share their value with the calls made on them, each of which keeps its
own hold: `close()` or `free()` while a twin waits lets go of the caller's
hold only, so the call settles with its answer, and the value is freed with
the last hold. `attachGrid`, the one call that changes the session, throws
with `code: "busy"` while a call holds it, as the addon does (#2329), so a
waiting call never sees a grid attached after it was made. Each call also listens to its handle's own `AbortController`,
which `abortCalls` aborts and replaces, so the calls it reaches are the ones
still waiting for their turn. Here `[Symbol.dispose]` is wasm-bindgen's `free()`,
which frees the handle object itself, so `abortCalls` afterwards throws as
any method on a freed object does; it must come before `free()` or the end
of a `using` block, where the addon's dispose is `close()` and it works
after.

The provider reaches the addon through one interface,
`OffThread.run(handle, method, args, signal)` (`AsyncOffThread`), which
calls the method's twin with `{ signal }`. `ARITY` says where each twin's
`asyncOptions` goes, and `tsc` holds it to the twins as `native.ts` declares them. A call that a newer one of the
same kind replaced is left to run, and its answer is dropped, until a later
cancel stops it too. Listing a file (`count`, `messageListing`, `variables`,
`sliceGrid`, `axisValues`) stays on the host's thread, reading what the
handle indexed when it opened. `Handle.runOffThread(method, args, signal)`
(#1527), the one internal method the extension ran its long calls through
before the twins, stays in the addon for a patch and is no longer called.

There is one queue, with one call at a time, for every panel and every CSV
export in the window: a call starts once the one before it has settled in
the addon. A long export holds up the renders of every panel until it ends,
and a panel's Cancel does not reach it; only the export's own notification
does, once it has run 10 seconds. Per-panel queues are left for later.

Two things this leaves for later. A lazy, JS-backed browser source cannot
reach `Session::open_source` off the main thread, because a `JsValue` is not
`Send`, so `load(source, { signal })` has to prefetch what it opens. And the
Gauss-Legendre latitudes a Gaussian grid places its rows by
(`gaussian.rs`, kept per thread) are now computed once per libuv thread, not
once per process.

## One window of a Zarr store

A store is many objects, and the browser fetches only the ones a view needs.
The store says which, in three rounds, each synchronous and reading only the
objects already handed over (#1083):

```mermaid
sequenceDiagram
    participant W as Worker (JS)
    participant B as bucket (HTTPS)
    participant H as wasm handle

    W->>B: GET zarr.json (or .zmetadata)
    W->>H: openStore(objects)
    W->>H: coordinateChunks(variable)
    H-->>W: ChunkRef[] for the coordinate arrays
    W->>B: GET each coordinate chunk
    W->>H: openStore(objects + coordinates)
    W->>H: planWindow({ variable, yDim, xDim, bounds, selection })
    H-->>W: WindowPlan { rows, columns, chunks }
    W->>B: GET each planned chunk
    W->>H: openStore(objects + chunks)
    W->>H: decodeWindow(request)
    H-->>W: Field over the window, placed at its own corners
```

A [sharded](https://zarr-specs.readthedocs.io/en/latest/v3/codecs/sharding-indexed/index.html) variable's `chunks` are shards, which can hold many steps or a large
area. So the plan also names each shard's index (`shardIndexes`, the shard's
last or first bytes). Once those are in the map, as `{ size, ranges }` under
the shard's key, planning again names the byte range of each inner chunk the
window touches (`innerChunks`). The Worker fetches those ranges and decodes
from them and the indexes alone (#1123).

```mermaid
sequenceDiagram
    participant W as Worker (JS)
    participant B as bucket (HTTPS)
    participant H as wasm handle

    W->>H: planWindow(request)
    H-->>W: WindowPlan { chunks, shardIndexes }
    W->>B: GET each shard (Range: bytes=-length)
    W->>H: openStore(objects + { size, ranges } per shard)
    W->>H: planWindow(request)
    H-->>W: WindowPlan { innerChunks }
    W->>B: GET each inner chunk (Range: bytes=offset-end)
    W->>H: openStore(objects + the inner ranges)
    W->>H: decodeWindow(request)
```

A cell is in the box when its center is, and a box across the seam of a
global grid is two runs of columns read as one window. The plan's keys are
spelled by the same code the read fetches with (`ZarrStore::chunk_keys`), so
fetching exactly those is enough. A key the Worker passes as `null` (a 404)
reads as the fill value, the way an absent chunk does, and a key it doesn't
pass at all is refused by name (#1124). Windows are planned over slices placed
on a regular latitude and longitude grid, as 1-D latitude and longitude
coordinates place them, and any other placement is refused. It's built behind
`fieldglass-wasm`'s `zarr` feature, and ships in the package's
`@fieldglass/wasm/full` entry (#1158).

## An ICON grid the file doesn't carry

An ICON field names its grid and leaves the coordinates to another file
([ADR-0019](../../decisions/0019-icon-grid-coordinates-come-from-outside-the-message.md)).
The split is the same as ADR-0005's: the host finds the bytes, and the
session decides whether they fit. Both hosts take the same bytes-in call
(`attachGrid`, shipped in #420), and the session matches by the grid's
UUID, grid number, reference number and point count, never by a file name
or a table.

The session itself finds CLAT and CLON already in the file, and coordinates
already attached. After that the extension looks in order: the UUID-to-file
association it remembers in `globalStorageUri` (dropped if the file no longer
matches), sibling files in the same folder (headers only), and files the user
picks with Choose Grid File… (shipped #1987), which accepts more than one
file because DWD publishes CLAT and CLON separately. The folder is read at its
top level only, and files there that disagree are offered to the user rather
than picked from. It reads the `grid_unresolved` placement to decide to offer
that, never the refusal's text, and tracks for each document what it has
attached. A grid NetCDF of up to 1.86 GB is read by range: the addon's
`attachGridFile(path)` hands `Session::attach_grid_source` (shipped #1988) a
file-backed source, so a file beside the field that holds nothing for it is
refused from its headers.

The browser app passes whatever bytes its page has. opendata.dwd.de sends no
CORS headers, so an app that wants DWD's files needs its own proxy. Neither
host makes a network request for a grid in 0.7.0; the opt-in download is
#1990, deferred.

## One field, from a bucket to a texture

This is the sequence the browser runs for a single GRIB2 message. Every arrow
into Rust is synchronous, and every network wait is in the Worker's
JavaScript.

```mermaid
sequenceDiagram
    participant A as app (main thread)
    participant W as Worker (JS)
    participant P as fetchplan (via fieldglass, in wasm)
    participant B as bucket (HTTPS)
    participant H as wasm handle
    participant G as GPU

    A->>W: want(source, run, field, level)
    W->>B: GET model.grib2.idx
    B-->>W: idx text
    W->>P: parseWgrib2Idx(key, idx).select(query)
    P-->>W: PlanItem { range, address, expect }
    W->>P: httpRangeHeader(item.range)
    W->>B: GET model.grib2 (Range: bytes=offset-end)
    B-->>W: one GRIB2 message
    W->>P: verifyEnvelope(item, bytes)
    Note over P: GRIB magic, edition and §0 length against the plan
    W->>H: open(bytes)
    W->>H: message(0)
    H-->>W: MessageInfo
    W->>P: verifyMessage(item, info)
    Note over P: parameter, level, reference time and forecast window against the plan
    W->>H: decode(0, { dtype })
    H-->>W: Field { values, mask, georef, stats }
    W->>H: palette(opts)
    H-->>W: Palette { lut, t0, t1, scale, masked, range }
    W-->>A: Field + Palette (one copy out of wasm memory, then transfer)
    A->>G: upload values + R8 mask + 256×1 LUT, proj4 → mesh
    Note over A,G: restyle = new Palette (1 KB of LUT, built once) plus one pass counting the cells for its range (#1156, #1196), no re-decode
    Note over A,G: shader = shipped snippet: normalize, NEAREST LUT lookup
```

These notes shape the two hosts:

- Memory. WebAssembly's linear memory never shrinks, so the layer holds no
  decode cache. The app decides which `Field`s to keep for an animation and
  drops the rest. napi keeps its caches, because the extension's repaint loop
  depends on them.
- Failure. The wasm crate builds with `panic = "abort"`, so a decoder panic
  ends the Worker. The app treats the Worker as disposable and restarts it, and
  the fuzz targets keep that rare.
- Sizing. `warp` outputs the caller's `width` × `height` when it names one,
  which is what a map view needs (#465). Otherwise it sizes the raster as the
  Equirectangular render target does, without the 720-pixel display floor
  (#2688): with no window it is the source `ni × nj`; over a window a lat/lon
  or Gaussian grid of square cells takes the columns the window covers, in the
  window's shape, and any other array grid, a rotated or projected one or one
  whose cells are not square (#2706), the window's shape in degrees at about its
  `ni × nj` cells over its own extent, either no taller than the rows the
  grid has in the window, so a window narrower than one column is drawn at
  the rows in view, not at the height its shape gives that column (#2703). A lookup grid with a
  single row or column is a list of cells, so its default
  is about one pixel a cell in the window's proportions, and `render` refuses
  it (#2083). The render options carry
  the same pair for the two latitude-and-longitude box targets. There, the
  default when it isn't named isn't `ni × nj`, but that shape raised to at
  least a 720-pixel long edge (#514), or the window's shape for a
  coordinate-lookup grid (#515). An array grid takes the window's shape on
  Web Mercator (#2664), and on Equirectangular for a rotated or projected
  grid (#2683) or a lat/lon or Gaussian grid whose cells are not square
  (#2706), with the pixels its floored `ni × nj` had, which past the floor is
  about one a cell. The size also reaches the overlay and contour
  projections and the pixel probe there, so a host that sets it for one must
  set it for all of them.
- Zoom. For JPEG 2000 ([5.40](https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp5-40.shtml)) fields, #463 lets the app decode at a lower
  wavelet level when the view is coarser than the grid. The georef it returns
  is derived, not the message's GDS, and the field is for display only: probe,
  CSV, contours and stats always use the full-resolution decode. The decode
  itself exists (`Grib2Reader::decode_message_raster_with`: 39.9 ms, 10.5 ms
  and 2.8 ms on the committed 451×337 RAP fixture at reductions 0, 1 and 2),
  and both hosts reach it through `decodeDisplay` (#1082). A message still
  downloading can be drawn coarse from its first bytes through
  `decodeDisplayPrefix` (#1785). The decision behind
  that shape is recorded under Decode options in
  [`02-trait-seams.md`](02-trait-seams.md).
- Precision. `Field.values` is f64 unless the packing provably fits f32. The
  R32F texture upload is a downcast the app asks for explicitly.
- Color. It's decided once, in Rust: `Palette` feeds both the CPU painter and
  the GPU lookup, and the app's `readPixels` is tested against `render()`. The
  tolerance is one lookup-table entry, not zero, because `Palette::normalize`
  narrows to `f32`, and that moves the index for about six positions in a
  million against `Palette::index`, the exact byte the painter writes.

  That bound holds only if the shader is handed a rebased domain. A shader
  that subtracts and divides raw `f32` values against raw `f32` bounds loses
  the domain, not just the last bit. Once the `f32` gap at `t0` passes one
  lookup step, about `t1 - t0 < 255 · |t0| · 2⁻²³`, the error has no bound
  within the ramp, measured at 127 entries for a manual range of 1.0 over
  values near `1e7`. Geopotential in m²/s², pressure in Pa and radiances all
  reach that regime under a tight manual range, so the app uploads `v − t0`
  and the cancellation stays in `f64`. That's why `t0` and `t1` are `f64`. Both
  the bound and the breakdown are pinned by
  `crates/fieldglass-core/tests/palette_golden.rs`.
- Trust. A `.idx` range is a claim. `verifyEnvelope` checks the fetched bytes
  against it (marker, edition, length) before they're opened, and throws
  `short_read` for a short transfer and `decode` for bytes that aren't the
  message, which is what a stale sidecar produces (#1081). It assumes a
  successful ranged response, so the Worker checks the HTTP status first. The
  planner calls are built behind `fieldglass-wasm`'s `fetchplan` feature and
  ship in the package's second entry, `@fieldglass/wasm/full`, beside Zarr,
  and the default entry leaves both out (#1158).

  `verifyMessage` then checks the opened message's parameter, level, reference
  time and forecast window against the sidecar line, comparing values rather
  than wording (`2 mb` is a message coded at 200 Pa), and throws `decode` for a
  valid message that's another field (#1093). An ECMWF line's MARS name must be
  one that ecCodes (2.34.1, 2.45.0 or 2.48.0) would give the message, judged on
  the codes, surfaces, statistics and probability alone, with the most specific
  match winning, so `mx2t3` isn't `mn2t3` and `100u` isn't `10u` (#1116,
  #1298). The checker can't tell some names from others that ecCodes gives the
  same message: wave-period heights from `swh`, the AIFS probabilities `tpl01`,
  `2tl273` and `10spg10` from `tp`, `2t` and `10si`, and, from tables version
  34 in ecCodes 2.48, `u`, `v` and `ws` from `100u`, `100v` and `100si`. An
  ECMWF `sfc` holds on any single-level surface, and on a pressure or
  isentropic one only where ecCodes' `levtype` definitions call it `sfc`, as
  for the AIFS `mcc` and `hcc` cloud layers (#1323). An ECMWF `number` is
  checked against the ensemble member, and a `type` of `cf`, `pf`, `em`, `es`
  or `ep` against the product template: a control or perturbed member (4.1,
  4.11), a mean or standard deviation (4.2, 4.12), or a probability (4.5,
  4.9), so a control line isn't a member's bytes (#1304). An `fc` or `an`
  is refused on any of those blocks or a percentile (4.6, 4.10), and one with
  a `number` on all but a member, so an operational line isn't a member's
  bytes (#1553).

  A wgrib2 line's probability, ensemble member, derived forecast and
  percentile are checked against the product template's block, so a
  probability line isn't the amount it's a probability of (#1117). An ECMWF
  member written with its ensemble type missing is compared as wgrib2 prints
  it, `low-res ctl` for member 0 and `+n` otherwise (#1304). A chemistry
  or aerosol line's constituent and its size and wavelength ranges are checked
  against templates [4.40](https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp4-40.shtml) to [4.48](https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp4-48.shtml) (#1130). A message on a product template the
  reader doesn't parse is checked on its reference time alone (#1126).
- The extension, later. "Open URL…" in VS Code (#247) is the same `fetchplan`
  call from TypeScript, with `fetch()` in the extension host, then the
  existing napi path. Nothing is new in Rust.
- Other hosts. PyO3 (numpy arrays for the values, mask and RGBA buffers), a
  CLI and MCP surface
  (`serde_json` of the same DTOs, #254), and a C ABI (`#[repr(C)]` on types
  that already qualify) are each one more binding of `Session`, not a new
  layer in this diagram.

## A BUFR file: the report table and stations on the map

A BUFR file opens to a table rather than a map
([ADR-0020](../../decisions/0020-bufr-reads-as-features-and-reports.md),
decision 4). The host reads `addressing()` once, sees `features`, and lists
the file with `reportMessages()`. Each message opens to its reports, one row
per element with its descriptor, name, value, unit and code meaning, and a
replicated block nested under its count. A message with a refusal shows its
reason in the list instead of its reports.

Picking an element in the table asks `points({ element })` for that element
across every report in the file. The extension draws the points with a
position over the existing map and overlays, through the same lon/lat path the
overlays take, colored through the same `Palette` a field uses, and shows the
full report on hover by asking `report(message, subset)` for the point under
the cursor (#1998). The browser module returns the same `PointFeatures` and
the app draws them its own way. The extension makes each of these calls
through its `*Async` twin, so the editor stays responsive while a large file
is read; the page and each running call hold a lease on the file, and closing
the page aborts its calls (#1085). A newer drawing or report aborts the one before
it of the same kind. Neither host decodes anything itself, and
neither keeps a value cache for BUFR: the reader keeps the offsets it found,
so a second `report` call costs one subset. A skew-T for a sounding and track
lines for a cyclone are later views (#2000).
