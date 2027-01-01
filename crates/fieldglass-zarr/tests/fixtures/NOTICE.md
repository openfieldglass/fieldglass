# Test fixture provenance

Every store in this directory was written by **zarr-python 3.3.0 with numcodecs
0.16.5**, by `tools/build_zarr_fixtures.py` in the repository root. None of the
chunk bytes were produced by this repository: they come from the reference
implementation, so a decode that agrees with `oracle.json` is agreeing with
zarr-python rather than with a second copy of our own arithmetic.

Regenerate with:

```sh
python3 tools/build_zarr_fixtures.py
```

## The source array

All but three stores hold the same 4×6 `float32` ramp in 2×3 chunks:

```python
(np.arange(24, dtype="<f4") * 0.5).reshape(4, 6)
```

It is deliberately tiny. What is under test is the framing — the codec chain,
the shuffle, the block table — not the volume, and a ramp makes a wrong answer
obvious: any transposition, byte-order slip or off-by-one block boundary breaks
the arithmetic progression, which the builder asserts before it writes.

Some stores depart from it on purpose:

| Store | Array | Why |
| --- | --- | --- |
| `blosc_multiblock` | 400×500 ramp, step 0.25 | Large enough that blosc splits the chunk into several blocks, so the block-offset table, the per-block split rule and the short final block are all exercised. |
| `blosc_bitshuffle_ragged` | 10×15 ramp, step 3.0 | An element count that is not a multiple of eight — the case blosc leaves un-shuffled at the tail. |
| `int16` | 4×6 `<i2`, values −12..11 | A non-float dtype, including negatives, so the dtype grammar is not only exercised on `<f4`. |
| `big_endian` / `v3_big_endian` | the ramp as `>f4` | The same numbers behind different bytes, which is the only way a byte-order bug shows up as a value error rather than as nothing. |

## Zarr v2 stores

Written with `zarr_format=2`, so each is a directory of `.zarray`, `.zattrs`
and dot-separated chunk keys.

- `raw` — no compressor at all, the floor case.
- `zlib`, `gzip`, `zstd`, `lz4` — one compressor each, no filter.
- `shuffle_zlib` — the shuffle filter ahead of a compressor, which is the
  filter-then-compressor ordering v2 specifies.
- `blosc_{blosclz,lz4,lz4hc,zlib,zstd}_{noshuffle,shuffle,bitshuffle}` — the
  blosc cross-product. Fifteen stores, because blosc's sub-codec and its
  shuffle are independent settings and a decoder can get either one right on
  its own.
- `blosc_multiblock`, `blosc_bitshuffle_ragged` — the two blosc edge cases
  described above.
- `fortran_order` — `order="F"`, which stores different bytes for the same
  numbers. Paired with a C-order store in the tests so the difference is
  asserted rather than assumed.
- `big_endian`, `int16` — the dtype-grammar cases above.

## Zarr v3 stores

Written with `zarr_format=3`, so each is a directory of `zarr.json` and
slash-separated `c/` chunk keys, and the codec chain is an ordered list rather
than a filter/compressor pair.

- `v3_bytes` — the `bytes` codec alone, the v3 floor case.
- `v3_gzip`, `v3_zstd`, `v3_blosc` — one compression codec after `bytes`.
- `v3_crc32c` — the checksum codec, which appends a trailing digest the decoder
  must verify and strip rather than hand back as data.
- `v3_crc32c_zstd`, `v3_crc32c_gzip`, `v3_crc32c_blosc` — `crc32c` *ahead*
  of a compressor, which v3 allows: the compressor decodes to the chunk with
  its checksum still on it, four bytes longer than the chunk (#1012).
- `v3_zstd_gzip` — two compressors stacked. On a chunk this small the zstd
  frame is longer than the chunk, so gzip decodes past the chunk's length
  (#1012).
- `v3_transpose` — the `transpose` codec, v3's replacement for v2's `order`.
- `v3_big_endian` — `bytes` with `endian: "big"`.
- `v3_shard` — the `sharding_indexed` codec: several inner chunks in one stored
  object, with an index that says where each begins.
- `v3_shard_sparse` — a shard whose index marks inner chunks as absent. An
  absent inner chunk is the fill value, not an error, and the index encodes it
  as an all-ones offset that a decoder must not read as a real position.

## `oracle.json`

The value oracle for every store above: for each one, each chunk's key, its
index in the chunk grid, and the exact values that chunk must decode to, taken
from the array zarr-python was handed. `every_committed_store_decodes_to_the_values_it_was_written_from`
in `tests/real_stores.rs` reads it, and
`the_corpus_covers_every_codec_the_crate_decodes` asserts the corpus has not
fallen behind the codecs the crate claims to support.

## Whole stores (#658)

`stores/` holds eight whole stores, written by the same script with
`--stores-only` (zarr-python 3.3.0, numcodecs 0.16.5, xarray 2026.7.0), and
`stores_oracle.json` records what zarr-python and xarray see in each. The
codec corpus above is one root array per store because it tests a chunk; these
test the walk and the region read.

| Store | What it covers |
| --- | --- |
| `v2_nested` | v2, consolidated (`.zmetadata`), `.` chunk keys, a nested group, `_ARRAY_DIMENSIONS`, a 5x7 array in 2x3 chunks — ragged on both axes — with only its top-left written, so whole chunks are absent. |
| `v2_slash` | The same layout with `/` chunk keys and no consolidated metadata, so the walker has to list the store. |
| `v3_nested` | The same layout in v3, consolidated inline in the root `zarr.json`, with `dimension_names`. |
| `v3_v2keys` | v3 with the `v2` chunk key encoding, a NaN fill value, no dimension names, unconsolidated. |
| `v3_sharded` | 4x4 shards of 2x2 inner chunks over a 5x7 array, sparse at both levels. |
| `v2_problems` | A `bz2` array (listed; reading it fails), a `<U4` array (left out) and a dimension-length clash (`x2`, listed on an anonymous axis of its own length since #2459, which the oracle's `unnamed` names), beside an array that reads. |
| `cf_v2`, `cf_v3` | One xarray dataset written in each edition: a packed `int16` with `scale_factor`, `add_offset` and `_FillValue`, and a float with a `-9999` sentinel. Their physical values are xarray's own decode. |

`cf_twin.nc` is the CF stores' dataset again, as NetCDF-4, written by the same
script with `--twin-only` (xarray 2026.7.0 through netCDF4-python). It is the
input that shows a Zarr store and a NetCDF file place a slice by the same rules
(#704): `crates/fieldglass/tests/zarr_netcdf_twins.rs` reads all three through
`Session` and requires the same answers.

The expected attributes apply the two things xarray does to `_FillValue` — v2
keeps it as the array's `fill_value`, and v3 writes a float one as base64 of its
bytes — computed in the script independently of the Rust that undoes them.

## Window stores (`windows/`, #1083)

`windows/window_v2` and `windows/window_v3` hold one forecast-shaped xarray
dataset in each edition: `t2m` over `(time, latitude, longitude)`, 3 x 8 x 12
float32 values in 1 x 3 x 4 chunks (ragged on latitude), with 1-D `time`,
`latitude` and `longitude` coordinates. Latitude runs 70 to 0 north to south and
longitude 0 to 330 in 30-degree steps, so the grid is global and a box can cross
its seam. v2 is consolidated and blosc-compressed (lz4, byte shuffle); v3 is
consolidated inline and zstd-compressed. Written by the same script with
`--windows-only` (zarr-python 3.3.0, numcodecs 0.16.5, xarray 2026.7.0), and
reproducible byte for byte.

`windows_oracle.json` records, per store, the chunks of the coordinate arrays and
five windows (a box and a time index each): the rows and column runs the box
holds, the chunks those cells sit in with their keys, and the window's values as
xarray reads them back from the store. A cell is in a box when its center is,
edges included, and columns are ordered eastward from the box's west edge. A
window is at least two cells each way, so a box holding one row or column takes
the next one (wrapping in longitude, the one before at the last row). The cases
cross chunk edges, cross the seam, cover the whole grid, put every edge on a
center, and hold one cell at the grid's corner. The script computes
all of it from the coordinate values, independently of the Rust under test.
`crates/fieldglass/tests/zarr_window.rs` and
`crates/fieldglass-wasm/tests/node/zarr.mjs` read it.

`windows/window_s2n_v2` and `windows/window_s2n_v3` (#1163) are the same
dataset with latitude running south to north, -60 to 0 in 10-degree steps
(3 x 7 x 12 values, same chunks), and latitude chunked by three so the equator
sits alone in the last chunk. In v3 the latitude's `fill_value` is 0.0, which
is zarr-python's own default for a float array, so zarr-python skips that chunk
(`write_empty_chunks=False`, its default) and `latitude/c/2` does not exist: a
coordinate chunk the store never wrote, which reads as the fill value and so as
the equator, as the Zarr spec has it. xarray reads it back as 0.0. Written by
the same script with `--windows-only` (zarr-python 3.3.0, numcodecs 0.16.5,
xarray 2026.7.0), and reproducible byte for byte. v2 cannot
state a `fill_value` apart from `_FillValue` through xarray, and a `_FillValue`
of 0 would mask the equator, so the v2 store keeps NaN and writes every chunk.
The oracle lists each store's unwritten coordinate chunks, and the script fails
if `latitude/c/2` is ever written. Four windows: across chunk edges, across the
seam, the whole grid, and the equator row (widened to the row before it).

`windows/window_sharded_v3` (#1123) is the north-to-south dataset again, with
its data variable sharded: shards of 1 x 6 x 8 holding inner chunks of 1 x 2 x 4,
so the grid is ragged both ways and the second shard of each axis carries index
entries for inner chunks past the array. `t2m` has its index at the end of each
shard (zarr-python's default, and what dynamical.org's stores write) and its
inner chunks through blosc (lz4, byte shuffle); `t2m_start` holds the same
values with its index at the start and its inner chunks through zstd. Both
index chains are `bytes` + `crc32c`. Step 1's cells at rows 2-3, columns 4-7 are
NaN, the fill value, so zarr-python writes no bytes for that inner chunk and its
index entry is the all-ones sentinel; the script fails if it is ever written.
`t2m` is written by xarray's `to_zarr` and `t2m_start` by zarr-python's
`create_array` with an explicit `ShardingCodec`, then the store is consolidated.
Written by the same script with `--windows-only` (zarr-python 3.3.0, numcodecs
0.16.5, xarray 2026.7.0), and reproducible byte for byte.

Its oracle entry gives, per variable and per window (the five of `window_v3`
and one over the unwritten inner chunk), the shards the window touches, each
shard's index range and size, the byte range of every inner chunk the window
intersects, and the values. The ranges come from the shard files themselves,
read with Python's `struct` (pairs of little-endian `uint64`, the all-ones
sentinel for an absent chunk), not through this crate; the values come back
through xarray. `crates/fieldglass-zarr/tests/shard_ranges.rs`,
`crates/fieldglass/tests/zarr_window.rs` and
`crates/fieldglass-wasm/tests/node/zarr.mjs` read it.

**Known divergence from zarr-python: an index entry over the index (#1123).**
`Sharding::read_index` refuses an entry whose bytes overlap the index's own,
on the whole-shard path and the ranged one alike. zarr-python 3.3.0 does not
check: a one-array store written with `ShardingCodec(chunk_shape=(2,),
index_location="end")` over `[1, 2, 3, 4]` (`uint8`, a 40-byte shard whose
index starts at byte 4), with chunk 1's entry rewritten to `(4, 2)` and the
crc32c recomputed with `google_crc32c`, reads back `[1, 2, 0, 0]`: the index's
first two bytes as data. The specification lays out the index and the chunk
content as separate parts of the shard and gives no case where they share
bytes, so such an entry is a malformed or hostile index. The hand-built case is
`entries_outside_the_shard_or_over_its_index_are_refused` in
`crates/fieldglass-zarr/src/shard.rs`.

## Transposed shards (`transposed_shards/`)

Four `float32` arrays whose codecs are `transpose` then `sharding_indexed`
(#1343), so each shard is handed to the sharding codec in the transposed axis
order, and its inner grid, its index and each inner chunk are laid out in that
order. Written by `tools/build_zarr_fixtures.py --transposed-shards-only`
(zarr-python 3.3.0, numcodecs 0.16.5) with `create_array(filters=[TransposeCodec
...], serializer=ShardingCodec(...))`, then consolidated, and reproducible byte
for byte. Values are `1.0 + 0.25 * i` in C order, so no array is symmetric.

- `square`: 4x4 in one shard of 2x2 inner chunks, order `[1, 0]`, the issue's
  case.
- `wide`: 6x8 in shards of 4x8, so two shards along y, the second ragged;
  inner chunks of 4x2 in the transposed 8x4 shard (2x4 in the array's order),
  index at the start, inner chunks through zstd.
- `cube`: 2x3x4, order `[2, 0, 1]`, which is not its own inverse, inner chunks
  of 2x1x1. Only `cube[0]` is written, so half the inner chunks are absent and
  read as the fill value, -1; the script fails if they are ever written.
- `twice`: 2x3x4 behind a `transpose` of order `[2, 0, 1]` and then one of
  `[1, 0, 2]`, inner chunks of 2x1x1. The two do not commute: they compose to
  `[0, 2, 1]`, and the other way round to `[2, 1, 0]`, so the array pins the
  order transposes compose in. The script fails if the case ever commutes.

`transposed_shards_oracle.json` gives, per array, the values zarr-python reads
back, the composed order (read off numpy's own transposes, not computed the way
this crate does), and for a few regions each the values and the byte range of
every inner chunk the region touches, read from the shard files with Python's
`struct`. `crates/fieldglass-zarr/tests/transposed_shards.rs` reads it, over a
shard read whole and over one read by range.

**Known divergence from zarr-python: the inner grid divides the transposed
shard.** The specification hands each codec the previous one's output, so the
sharding codec's `chunk_shape` must divide the transposed shard, and that is
how zarr-python 3.3.0 encodes and decodes it. Its metadata check, though, holds
`chunk_shape` to the untransposed shard (`ShardingCodec.validate` in
`zarr/codecs/sharding.py`), so it refuses to create an array whose inner chunks
divide only the transposed one, and the fixtures above use inner chunks that
divide both. This crate follows the specification and reads such an array; the
hand-built case is `an_inner_grid_that_divides_only_the_transposed_shard_is_read`
in `transposed_shards.rs`.

## Wrapped shards (`wrapped_shards/`)

Six `float32` arrays whose codecs put bytes-to-bytes codecs after
`sharding_indexed` (#1303), so each runs over the whole shard, its inner chunks
and its index together. Written by `tools/build_zarr_fixtures.py
--wrapped-shards-only` (zarr-python 3.3.0, numcodecs 0.16.5) with
`create_array(serializer=ShardingCodec(...), compressors=[...])`, then
consolidated. gzip stamps the time into each member it writes, so a rerun
changes the gzip shards' bytes, not what they decode to. Values are
`1.0 + 0.25 * i` in C order unless a case says otherwise, and the fill value is
-1.

- `gzip`: `[sharding_indexed, gzip]`, the issue's case. 6x8 in shards of 4x8,
  so the second shard is ragged, holding 2x4 inner chunks, the index at the
  end. Cells `[0:2, 4:8]` are written as the fill value, so that inner chunk is
  left out of the first shard.
- `crc32c_zstd`: `[sharding_indexed, crc32c, zstd]`, two codecs after the
  shard, the index at the start, and inner chunks through zstd.
- `transposed`: `[transpose [1, 0], sharding_indexed, gzip]`, a codec on each
  side of the sharding codec (#1343 and #1303 together).
- `inner_gzip`: `[sharding_indexed, gzip]` with inner chunks through gzip over
  standard normal values from seed 1303, which do not compress. Its shard is
  longer than its elements and its index together, so a read that bounded the
  outer gzip by those alone would refuse a valid shard; the script fails if it
  ever is not. `crc32c_zstd`'s shard is longer than that too, from zstd's
  framing on small inner chunks.
- `index_start`: `[sharding_indexed, gzip]` 4x4 in one shard of 2x2 inner
  chunks, the index at the start. Every inner chunk is written and the inner
  codec is `bytes` alone, so the shard is exactly its 64 element bytes and its
  68-byte index; the script fails if it ever is not.
- `plain_index`: `[sharding_indexed, crc32c, gzip]`, the same geometry with the
  index at the end and `index_codecs` of `bytes` alone, so a 64-byte index with
  no checksum. Also exactly its elements and its index.

`wrapped_shards_oracle.json` gives, per array, the values zarr-python reads
back, whole and for a few regions, and per shard its stored length, its length
once the codecs after the sharding codec are undone (by Python's `gzip`
module and numcodecs, not zarr-python or this crate) and how many inner chunks
its index marks absent, read with Python's `struct`.
`crates/fieldglass-zarr/tests/wrapped_shards.rs` reads it through `ZarrStore`
and `ChunkDecoder`, and `crates/fieldglass/tests/wrapped_shards.rs` through
`Session`.

The Zarr specification lets a writer leave unused space between inner chunks.
A shard compressed whole is rewritten whole, so zarr-python writes none, and
this crate holds the codecs after the sharding codec to the most a shard with
none can be: every inner chunk grown by its own codecs at their worst, and the
index. A shard past that is refused as past its ceiling rather than inflated
without limit; the hand-built case is `a_shard_past_its_bound_is_refused` in
`wrapped_shards.rs`.

## fixedscaleoffset store (`fixedscaleoffset/`, #1823)

One consolidated v2 group of ten arrays whose `filters` hold numcodecs'
`FixedScaleOffset`, written by `tools/build_zarr_fixtures.py
--fixedscaleoffset-only` (zarr-python 3.3.0, numcodecs 0.16.5, numpy 2.4.6,
xarray 2026.7.0). The filter's definition is numcodecs'
`numcodecs/fixedscaleoffset.py` at 0.16.5: encode stores
`np.around((x - offset) * scale)` as `astype`, and decode is
`(enc / scale + offset).astype(dtype)`.

`fixedscaleoffset_oracle.json` gives, per array, the values zarr-python reads
back and the physical values xarray decodes with CF applied. The script also
decodes every chunk with numcodecs alone, its filters undone in reverse, and
requires the same values, and it checks that each case below really tells the
right reading from the wrong one before it writes the oracle.

| Array | Filter | What it covers |
| --- | --- | --- |
| `same_type` | `<f4` as `<f4`, scale 100, offset 1000, blosc zstd bitshuffle | NASA POWER's filter and compressor. 20x30 in 10x15 chunks, one NaN. numpy divides float32 codes in float32: dividing in float64 and rounding gives other values in about half the cells. |
| `int16` | `<f4` as `<i2`, scale 100, offset 280, zlib | Integer codes are divided in float64, then cast to float32: dividing in float32 gives other values in some cells. |
| `half_even` | `<f8` as `<i2`, scale 2, offset 0 | Values at exact halves of a code, which `np.around` rounds to even on encode. |
| `uint8` | `<f8` as `\|u1`, scale 10, offset 1000 | numcodecs' docstring example: one-byte unsigned codes. |
| `reciprocal` | `<f8` as `\|u1`, scale 10, offset 0 | Every code 0 to 255. numpy divides by the scale: multiplying by its reciprocal gives other values in 91 of the 256 cells, and no offset or later cast hides the last bit. |
| `big_endian` | `>f8` as `>i2`, scale 4, offset -5, no compressor | Big-endian codes and values. |
| `shuffle_after` | `<f4` as `<i2`, then `shuffle` of 2 bytes, zlib | The shuffle is over the codes and is undone first. |
| `shuffle_before` | `shuffle` of 2 bytes, then `<i2` as `<i4`, scale 1, offset 3, zlib | The filter is over shuffled elements, into wider codes, and is undone first. |
| `fortran` | `<f4` as `<i2`, scale 10, `order: "F"` | Codes laid out by column. |
| `cf_int` | `<i4` as `<i2`, scale 0.3, offset 1000, with `scale_factor` 0.5, `add_offset` -100 and fill value 1000 | CF applied after the filter. numpy casts the decoded float to int32 by truncation toward zero, so 987 reads back 986 and -46 reads back -46, where rounding or flooring would not. Four cells decode to the fill value and are masked. |

`crates/fieldglass-zarr/tests/fixedscaleoffset.rs` reads it through
`ZarrStore`, and `crates/fieldglass-wasm/tests/node/zarr.mjs` through the
browser module's `openStore`. The fuzz corpus's
`fixedscaleoffset_shuffle_after.*` are `shuffle_after`'s `.zarray` and its
chunk `0.0`.

## zstd wide-window store (`zstd_wide_window/`)

A v2 `uint8` array of `(64, 64)` in one 4 KiB chunk under the `zstd`
compressor, whose chunk `0.0` is a hand-built zstd frame stating a 64 MiB window
over 128 MiB of zeros in RLE blocks (#989). The frame is byte for byte the one
in `crates/fieldglass-netcdf/tests/fixtures/hdf5_zstd_wide_window.h5`, whose
NOTICE entry describes it. The store is not in `oracle.json`: it has no values
to compare. `tests/codec_bombs.rs` reads it through `ZarrStore` under a tracking
allocator and requires the window refused before the decoder holds any of it.
Written by `tools/build_zstd_wide_window_fixtures.py`, reproducibly.

## Zipped stores (`zips/`, #2066)

Twenty-two ZIP archives, each a whole store in one file as zarr-python's
`ZipStore` keeps it. All but the two `repairs_` archives, the two `left_out_`
archives, the four `clash_` archives, `reads_as_v2`, `bool_fill_v2`, `fill_value_attribute_v2`, which are built by hand, and the two `wide_sentinel_` archives, which zarr-python writes from their own script (all below), are written by `tools/build_zarr_fixtures.py --zips-only` with
zarr-python 3.3.0 and numcodecs 0.16.5, through Python 3.12's `zipfile` (which
`ZipStore` writes with).

| Archive | How it was written | What it covers |
| --- | --- | --- |
| `v2_nested`, `v3_sharded` | Every object of the committed store of that name copied into a `ZipStore`, stored (method 0). | v2; a stored shard. |
| `v2_slash`, `v3_nested`, `v3_sharded_deflated` | The same, deflated (method 8). `v3_sharded_deflated` copies `v3_sharded`. | v2 unconsolidated, so the walk lists the archive; v3; a deflated shard. |
| `written_v2` (stored), `written_v3` (deflated) | A group, an array and a nested array written into a `ZipStore` by zarr-python itself, then `zarr.consolidate_metadata`. | A ZIP entry cannot be overwritten, so consolidating writes `.zgroup` and `.zattrs` (v2) or `zarr.json` (v3) a second time. Both copies stay in the archive. |
| `v3_nested_zip64` | `v3_nested.zarr.zip` with every central directory size and offset moved into a Zip64 extra field and the Zip64 end records added (APPNOTE 4.3.14, 4.3.15, 4.5.3). The local headers and data are unchanged. | Zip64. zarr-python writes it only past 4 GiB or 65,535 entries, which no committed fixture can be. The script checks that Python's `zipfile` reads every entry of the rewrite as it reads the original. |
| `v2_nested_in_folder` | The `v2_nested` store zipped by `zipfile` inside a `v2_nested.zarr/` folder, with an entry for each directory, as `zip -r` and file managers write it. | A store that is not at the archive's root. |
| `repairs_v2` | Hand-written by `tools/build_zarr_repair_fixtures.py` (#2338), standard library only, entries stored (method 0). A consolidated v2 store: `.zmetadata` states no `zarr_consolidated_format`; the root `.zgroup` states no `zarr_format`; `/t/.zarray` has a leading `/` and states no `zarr_format` (`t` is a 4-element `<i2` array of 1..4, its one chunk at `/t/0`, the prefix its document is stored under: zarr-python 2.18.3 copies store keys into `.zmetadata` as they are, #2402); `g/.zgroup` states `zarr_format` 3; `h/.zattrs` is a list; and every entry name separates folders with `\`, as older .NET `ZipFile` writes them. | Every v2 metadata repair the reader makes, and the ZIP name separator, each a finding. No writer makes these faults. |
| `left_out_v3` | Hand-written by `tools/build_zarr_left_out_fixture.py` (#2389), standard library only, stored. A v3 store: `tas`, a 2 x 3 `float32` array of 0..5 in one regular chunk; `ragged`, a 4 x 3 `float32` array in the zarr-extensions `rectilinear` chunk grid (rows in chunks of 1 and 3, inline), no chunk written; and `broken/zarr.json`, which is not JSON. | Two arrays left out with codes of their own: `ragged` as `rectilinear_chunks`, which #2074 tracks, and `broken` as `unreadable_document` naming `zarr.json`. No writer the repository pins writes a rectilinear grid. |
| `left_out_consolidated_v3` | Hand-written by the same script (#2511), stored. A v3 store whose only document is the root `zarr.json`, every node in its `consolidated_metadata`, as a store built from references may be: `tas` as in `left_out_v3`, its chunk at `tas/c/0/0`; `broken`, an array whose `chunk_shape` is a string; `g`, a group whose `attributes` is a number; and `/h`, a group that states no `zarr_format`. | `broken` left out as `unreadable_document` naming `consolidated_metadata`, and two findings that name the root's `zarr.json` and the entry. No writer makes these faults. |
| `clash_v2`, `clash_v2_consolidated`, `clash_v3`, `clash_v3_consolidated` | Hand-written by `tools/build_zarr_dimension_clash_fixtures.py` (#2459), standard library only, stored. One layout of `int16` arrays, each in one chunk, each array's values its own (`base + index`): in the root, `a` (5 on `x`), `grid` (3 x 4 on `x`, `y`), `phony_named` (7 on a dimension named `phony_dim_0`), `twice` (2 x 3 on `z`, `z`), `wide` (3 x 6 on `x`, `y`) and the coordinate `x` (3 on `x`); in `g`, `p` (2 on `t`), `q` (4 on `t`), `r` (9 on `x`), `u` (1 on `s`), `v` (2 on `s`) and `w` (8, no names). v2 names the axes in `_ARRAY_DIMENSIONS`, v3 in `dimension_names`. The `_consolidated` archives hold only the root's documents, every node in its `.zmetadata` or `consolidated_metadata`, and the chunks. | Every way an array's names can give a dimension of its group another length, each listed on anonymous axes of its own lengths with a note: before the coordinate, on one axis of two, one dimension on two axes, and between two arrays neither of which is a coordinate; a dimension of another group of the same name, which is no clash; a stated `phony_dim_0`, which no anonymous axis takes; and an unnamed `w` after the clashing `q`, which keeps the `phony_dim_0` it had when `q` was left out, as a clashing array's axes are numbered last. The same script writes `fieldglass-fetchplan`'s `tests/fixtures/zarr/clash_v2.kerchunk.json`, a kerchunk reference document of `clash_v2`, every chunk inline. No writer the repository pins writes such a store; xarray 2026.7.0 and netCDF-C 4.9.3 refuse one whole. |
| `repairs_v3` | Hand-written by `tools/build_zarr_repair_fixtures.py`, as `repairs_v2` is, stored. An unconsolidated v3 store: the root `zarr.json` states no `zarr_format`; `a/zarr.json` states `node_type` `"Array"`; `b/zarr.json`, a 4-element `int16` array of 1..4, states no `zarr_format`, its one chunk at `b/c/0`. | Every v3 metadata repair, each a finding. |
| `reads_as_v2` | Hand-written by `tools/build_zarr_reads_as_fixture.py` (#2632), standard library only, stored. An unconsolidated v2 store of six 2 x 2 arrays on `y` and `x`, each holding the stored -1, 0, 1 and 2 in one uncompressed chunk at `<name>/0.0`, `fill_value` null: `us`, `<i2` with `_Unsigned` `"true"`; `s`, `<i2` with none; `sf`, `<i2` with `_Unsigned` `"false"`; `ub`, `|i1` with `_Unsigned` `"True"`; `b`, `|i1` with `valid_range` `[0, 255]`; `bm`, `|i1` with `valid_min` 0 and `valid_max` 255. | The type each array reads as (#2561): `ushort` and `ubyte` under `_Unsigned`, and `byte` for the two whose range is one of unsigned bytes, as a Zarr byte's range does not make it unsigned (#2590), the two 255s each a finding, as no byte, which `crates/fieldglass/tests/reads_as.rs` holds through `Session::findings`. Behind the conformance suite's `zarr/reads_as_v2/` cases; `crates/fieldglass/tests/reads_as.rs` requires it to list and read as the store it builds in memory. zarr-python 3.3.0 reads every array's stored values as written. xarray 2026.7.0 decodes `us` to `uint16` 65535, 0, 1, 2, and reads `ub` as signed, as it takes `_Unsigned` only as lowercase `true` (`xarray/coding/variables.py`), where netCDF4-python, and this reader, also take `True`. |
| `bool_fill_v2` | Hand-written by `tools/build_zarr_bool_fill_fixture.py` (#2699), standard library only, stored. An unconsolidated v2 store, uncompressed: `flag_false` and `flag_true`, 3 x 2 `|b1` arrays on `y` and `x` in chunks of one row, `fill_value` `false` and `true`, rows `[False, True]` and `[True, False]` written and the third row never; `count`, the same as `|u1` with `fill_value` 0 and rows `[0, 1]` and `[2, 0]`; `level`, a `|b1` coordinate of three points in chunks of one, `fill_value` `false`, holding `False` and `True` and its third chunk never written; and `t`, a 3 x 3 x 2 `|u1` array on `level`, `y` and `x` holding 0..17. Each `.zarray` has the keys zarr-python 2.18.7 writes, and `false` is the fill it writes for a `bool` array by default (`zarr.zeros`, `zarr.create`, `zarr.open_array` and `zarr.array`; `zarr.empty` writes `null`). | A v2 `bool` array's fill hides no stored value: every stored `false` and `true` reads as 0 and 1, and only a chunk never written reads as missing, held by `tests/fill_value_of_type.rs` and, for the `level` axis of `t`, by `crates/fieldglass/tests/out_of_type_attributes.rs` through a Session. `count` is the numeric case, whose fill is its `_FillValue`. zarr-python 2.18.7 and 3.5.0 read every stored value as written and the rows never written as the fill. xarray 2026.12.0 (zarr 3.5.0) reads `flag_false` as `[[nan, True], [True, nan], [nan, nan]]`, `flag_true` as `[[False, nan], [nan, False], [nan, nan]]`, `level` as `[nan, True, nan]` and `count` as `[[nan, 1], [2, nan], [nan, nan]]`: the known difference the `fieldglass_zarr` crate doc records. |
| `fill_value_attribute_v2` | Hand-written by `tools/build_zarr_fill_value_attribute_fixture.py` (#2692), standard library only, stored. An unconsolidated v2 store, uncompressed, of eight arrays of 8 elements on `x` in chunks of 4, chunk `0` written and chunk `1` never: `v`, `<f4`, `fill_value` 0.0, `_FillValue` -9999, storing 0, -9999, 1, 2; `agree`, the same with `fill_value` -9999.0, as netCDF-C's NCZarr writes both; `unfilled`, the same with `fill_value` null; `text`, `v` with the `_FillValue` stated as `"-9999"`; `flag`, `|b1`, `fill_value` false, `_FillValue` 1, storing false, true, true, false; `nan`, `v` with `fill_value` `"NaN"` and `_FillValue` `"NaN"`; `unread`, `v` with the `_FillValue` `"none"`, which holds no number; and `count`, `<i2` with `_Unsigned` `"true"`, `fill_value` -1 and `_FillValue` 65535, storing -1, 0, 1, 2. | The v2 `fill_value` is what a chunk never written holds and the `_FillValue` attribute what a physical read masks, with a `zarr.attributes.fill-value` finding for `v`, `text` and `flag`, held by `tests/fill_value_attribute.rs`. Read on 2027-01-01 with the script's `--oracle`, from the store unzipped, with zarr-python 3.3.0, xarray 2026.7.0 and netCDF4-python 1.7.4 (netCDF-C 4.9.3, `#mode=zarr,file`, each array in a store of its own): zarr-python reads every stored value as written and the unwritten chunk as the fill (`unfilled` as 0). netCDF-C reads `v` as `[0, _, 1, 2, 0, 0, 0, 0]`, `agree` as `[0, _, 1, 2, _, _, _, _]` and `unfilled` as `[0, _, 1, 2, 0, 0, 0, 0]`; `nan` as `[0, -9999, 1, 2, _, _, _, _]`; it aborts (SIGABRT) on `text` and `unread`, and refuses `flag` (NCZarr error) and `count` ("Numeric conversion not representable"). xarray masks the `fill_value` of each, whatever its `_FillValue`: `v` and `text` are `[nan, -9999, 1, 2, nan, nan, nan, nan]`, `unread` `[nan, -9999, 1, 2, nan, nan, nan, nan]`, `flag` `[nan, True, True, nan, nan, nan, nan, nan]` and `count` `[nan, 0, 1, 2, nan, nan, nan, nan]`, the known difference the `fieldglass_zarr` crate doc records. The `_FillValue` the store holds is then no attribute xarray keeps: its zarr backend sets the attribute to the `fill_value` (`use_zarr_fill_value_as_mask`, which `open_dataset` does not pass on). |
| `wide_sentinel_v2`, `wide_sentinel_v3` | Written by `tools/build_wide_sentinel_fixtures.py` (#2772) with zarr-python 3.3.0 (`zarr_format` 2 and 3), uncompressed and unconsolidated, then zipped with every entry stored. Arrays of 8 elements on `x` in chunks of 4, chunk `0` written and chunk `1` never: `i64_text` and `i64_number`, `int64` storing `i64::MIN`, `i64::MAX`, `i64::MAX - 1`, 0, with `missing_value` the text `"9223372036854775807 9223372036854775808"` and the JSON integer 9223372036854775807; `u64_text` and `u64_number`, `uint64` storing 0, `u64::MAX`, `u64::MAX - 1`, 1, with `missing_value` `"18446744073709551615"` and 18446744073709551615; `i64_past`, the `int64` data with `missing_value` 9223372036854775808, which is no `int64`. The v2 arrays have `fill_value` null except `i64_fill` (`fill_value` 9223372036854775806, no `_FillValue`) and `i64_mismatch` (the same `fill_value`, `_FillValue` 9223372036854775807). Every v3 array has `fill_value` `MAX - 1` of its type, and v3 adds `x`, the coordinate of `x`, as `i64_number`, and `field`, `float64` 0 to 15 on `(x, y)`, 8 by 2. | A 64-bit sentinel masks its own value and not the neighbor one `f64` away (`i64::MAX` and `i64::MAX - 1` are both 2^63 as a double, `u64::MAX` and `u64::MAX - 1` both 2^64), held by `tests/wide_sentinels.rs` and `crates/fieldglass/tests/kerchunk_wide_sentinel.rs`. The oracles are under "64-bit sentinels one `f64` from a neighbor" below. |

Each entry's modification time is pinned to 2026-01-01 so a rebuild writes the
same bytes. All but `written_v3` rebuild byte for byte (the `repairs_`,
`left_out_` and `clash_` archives, `reads_as_v2`, `bool_fill_v2`, `fill_value_attribute_v2` and the `wide_sentinel_` archives are not in `zips_oracle.json`;
`tests/zipped_stores.rs` and the conformance suite hold the `left_out_` archives' lists; `tests/dimension_clash.rs` holds the `clash_` archives' lists and values; `tests/repair_findings.rs` holds
the `repairs_` archives' values and findings); zarr-python writes that
one's chunks in the order its asynchronous writes finish.

`zips_oracle.json` records, for each archive, the compression methods its
entries use, the names it holds twice, the folder the store sits in, and every
array zarr-python reads from the archive itself (opened with `ZipStore` in read
mode), with its shape and values. `tests/zipped_stores.rs` requires the same
values from `ZipObjects`, and for the seven archives that copy a committed
store, the same tree, attributes, values and physical values as that store
read unzipped. `crates/fieldglass/tests/zarr_zip.rs` requires the same
variables and slices through `Session::open` and `Session::open_source` as
through `Session::open_store` on the directory.

**Two names for one entry.** The ZIP specification does not say which of two
entries with one name a reader takes. zarr-python reads a `ZipStore` through
Python's `zipfile`, which takes the later central directory record, and
that is the copy holding the consolidated metadata. `ZipObjects` takes the
later one too; `a_consolidated_zip_store_reads_its_later_root_document`
holds it.

The fuzz corpus's `v3_nested.zarr.zip` is `zips/v3_nested.zarr.zip`.

## Fill values the JSON parser alters (#2693, #2701): no fixture

The tests in `tests/fill_value_of_type.rs` for these build their stores in
memory, so no file here holds them. Each array is four elements in two
chunks of two, the first chunk written (0 and 2, or `true` and `false`), the
second never written. The oracle ran on the same documents written to disk by
hand: zarr-python 3.3.0, xarray 2026.12.0, numpy 2.6.0, Python 3.12, under
`systemd-run --user --scope -p MemoryMax=4G` with `python3 -I`. Reads are of
the four elements; xarray's are its default decode.

| fill as written | type | zarr-python 3.3.0 (v2 and v3) | xarray, v2 | xarray, v3 | Fieldglass |
|---|---|---|---|---|---|
| `100.0`, `1e2`, `2.55E+2` | int16, uint8 | the integer | masks it | the integer | the integer; v3 repaired |
| `-0` / `-0.0` | int16 | 0 | masks 0 | 0 | 0; v3 `-0.0` repaired |
| `0`, `1.0` | bool | `False`, `True` | masks it | the bool | 0, 1; v3 repaired |
| `1e-400` | float64, float32 | 0.0 | masks every 0 | 0.0 | 0; v2 repaired, masks every 0 |
| `-1E-400` | float64 | -0.0 | masks every 0 | -0.0 | -0; v2 repaired, masks every 0 |
| `0e-400` | float64 | 0.0 | masks every 0 | 0.0 | 0, no finding |
| `1e-400` | int16, bool | 0, `False` | masks 0 | 0, `False` | **missing**, ignored |
| `9007199254740993.5` | int64 | 9007199254740994 | masks it | 9007199254740994 | **missing**, ignored |
| `-9223372036854775809` | int64 | refuses (`OverflowError`) | refuses | refuses | missing, ignored |
| `-9223372036854775808` | int64 | i64::MIN | masks it | i64::MIN | i64::MIN |
| `1e400` | float64 | inf | masks inf | inf | **refused**: the document "is not JSON (number out of range)" |

Bold marks a divergence. A whole number is a value of an integer type, and a
fraction is not (#2619): v3 permits only "a JSON number with no fraction or
exponent part ... within the representable range of the data type", and
1e-400 and `9007199254740993.5` are fractions as written, which zarr-python
reads only after Python's `float` has rounded them. serde_json refuses a
number past a double's range, such as 1e400, so the whole document is
unread, where zarr-python reads it as an infinity.

## A sentinel stated as the unsigned value of a stored one (#2718)

`tests/unsigned_sentinel.rs` builds its stores in memory; nothing is
committed for it. The same arrays are written as a v2 and a v3 store, each
a signed integer, uncompressed, in one chunk; all but the last two state
`_Unsigned = "true"`.

The NUG says "The `_FillValue` attribute should have the same data type as
the variable it describes" (Best Practices, Missing Data Values), and
65535 is no `int16`. Fieldglass reads such an entry, up to 32 bits, as the
stored value whose bits it is, -1, masks it, and reports the repair under
`netcdf.attribute.unsigned-sentinel`, as it reads a netCDF file (#2550).
Written to disk in the test's layout and read by xarray 2026.7.0
(`open_zarr`, zarr-python 3.3.0, one array per store), the same in either
edition (`_` is missing):

```
array   stored          attributes                        xarray 2026.7.0                    Fieldglass
mv      [-1, 1, 2, 3]   missing_value 65535               [nan, 1, 2, 3]                     [_, 1, 2, 3], repaired
two     [-1, -2, 1, 2]  missing_value [65534, 65535]      [nan, nan, 1, 2]                   [_, _, 1, 2], repaired
byte    [-1, 1, 2, 3]   int8, missing_value 255           [nan, 1, 2, 3]                     [_, 1, 2, 3], repaired
fv      [-1, 1, 2, 3]   _FillValue 65535                  OverflowError (out of bounds)      [_, 1, 2, 3], repaired
int     [-1, 1, 2, 3]   int32, _FillValue 4294967295      OverflowError (out of bounds)      [_, 1, 2, 3], repaired
long    [-1, 1, 2, 3]   int64, _FillValue 2^64 - 1        OverflowError                      [2^64, 1, 2, 3], not used
signed  [-1, 1, 2, 3]   no _Unsigned, missing_value 65535 [-1, 1, 2, 3]                      [-1, 1, 2, 3], not used
off     [-1, 1, 2, 3]   _Unsigned "false", the same       [-1, 1, 2, 3]                      [-1, 1, 2, 3], not used
```

xarray agrees on every `missing_value`. A known divergence: it refuses
a `_FillValue` so stated, and Fieldglass reads it as it reads the
`missing_value`; opened together, one such array makes xarray refuse the
whole store. Nothing past 32 bits is repaired, a cap kept as policy, as a
netCDF reader keeps it (2^64 - 1 is no exact `f64` either), so `long`'s is
reported under `cf.attribute.value-of-type`.

## 64-bit sentinels one `f64` from a neighbor (#2772)

`zips/wide_sentinel_v2.zarr.zip` and `zips/wide_sentinel_v3.zarr.zip` (the
table above) are built by `tools/build_wide_sentinel_fixtures.py`, which
also writes the NetCDF twin and kerchunk reference in
`crates/fieldglass/tests/fixtures/kerchunk_netcdf` (that crate's
`NOTICE.md`). Run in the pre-commit venv under a 4 GiB memory cap, it
rebuilds every file byte for byte and prints these oracles.

CF compares a `_FillValue` or `missing_value` with the stored value, which
for an `int64` or `uint64` is an integer. netCDF-C and netCDF4-python 1.7.4
compare the integers, so a `missing_value` of `i64::MAX` masks that cell
only. Read on 2027-01-01 (`_` is missing, `M` is the type's largest value,
and cells 4 to 7 are the unwritten chunk):

```
array         stored                 zarr-python 3.3.0   xarray 2026.7.0              Fieldglass
i64_number    [MIN, M, M-1, 0]       as stored (no CF)   [MIN, _, _, 0]               [MIN, _, M-1, 0]
u64_number    [0, M, M-1, 1]         as stored           [0, _, _, 1]                 [0, _, M-1, 1]
i64_text      [MIN, M, M-1, 0]       as stored           no mask (text not read)      [MIN, _, M-1, 0], repaired
u64_text      [0, M, M-1, 1]         as stored           no mask (text not read)      [0, _, M-1, 1], repaired
i64_past      [MIN, M, M-1, 0]       as stored           [MIN, _, _, 0]               no mask, said
v2 i64_fill   [MIN, M, M-1, 0]       as stored           cells 1, 2 and 4 to 7        cells 2 and 4 to 7
```

xarray widens the sentinel and the data to `float64` before it compares
them, so it masks both neighbors, and `i64_past`'s 2^63 matches both too.
That is a known divergence: Fieldglass follows CF and netCDF-C, comparing
the stored integer, and reports `i64_past`'s value under
`cf.attribute.value-of-type` as no value of its type. On v3, xarray masks
the unwritten chunk as well, since it reads the `fill_value` `M - 1` as a
mask; Fieldglass reads a v3 `fill_value` as data, as the crate docs say.

## Python's bare `NaN`, `Infinity` and `-Infinity` (`stores/non_finite_*`, #2800)

Four stores, `non_finite_v2`, `non_finite_v2_consolidated`, `non_finite_v3`
and `non_finite_v3_consolidated`, written by zarr-python 3.3.0 itself
through `tools/build_zarr_non_finite_json_fixtures.py` (Python 3.12, the
pre-commit venv), uncompressed, reproducible byte for byte. Each holds a
group with the attributes `g = NaN` and `title = "NaN"`, and two `float32`
arrays of 4 on `x` in chunks of 2: `v`, `fill_value` NaN, storing 1, -999,
NaN, 2, with `missing_value = [-999, NaN]`, `valid_min = -Infinity`,
`valid_max = Infinity`, `units = "NaN"` and `long_name = "v"`; and `b`,
`fill_value` 0, chunk 0 storing 1, 2 and chunk 1 never written. A v2 array
states `_ARRAY_DIMENSIONS`, a v3 one `dimension_names`.

zarr-python writes every attribute with Python's `json` and its default
`allow_nan=True`, so each non-finite one is the bare word: `"g": NaN`,
`"missing_value": [-999.0, NaN]`, `"valid_min": -Infinity`. RFC 8259
(section 6) has no such number. It writes a `fill_value` NaN as the string
`"NaN"`, as both Zarr specs spell one. The script then rewrites `b`'s own
`.zarray` or `zarr.json` to `"fill_value": Infinity`, bare, which neither
spec allows and no writer the repository pins makes; zarr-python 3.3.0
reads it as the float, and refuses a bare token on an integer type
(`TypeError: Invalid type: nan. Expected an integer.`).
`zarr.consolidate_metadata` then writes the consolidated stores'
`.zmetadata` and root `zarr.json` with `b`'s fill as the string
`"Infinity"` and every attribute bare as before.

Read by zarr-python 3.3.0 and xarray 2026.7.0 (`open_dataset`,
`engine="zarr"`), the same from every store unless noted:

```
        zarr-python 3.3.0                          xarray 2026.7.0
group   attrs g nan, title "NaN"
v       [1, -999, nan, 2], fill nan                [1, nan, nan, 2]
b       [1, 2, inf, inf], fill inf                 v2: [1, 2, nan, nan]; v3: [1, 2, inf, inf]
```

xarray masks a v2 `fill_value` as the `_FillValue`, the known difference
the `fieldglass_zarr` crate doc records. `tests/non_finite_json.rs` holds
what Fieldglass reads: every attribute, the text `"NaN"` as text, `v`
physical `[1, _, _, 2]`, `b` `[1, 2, inf, inf]`, and one
`zarr.metadata.json` finding for each document that writes a bare word.

## Licensing

These are synthetic arrays generated by the build script — `np.arange` ramps,
not anyone's data. No third-party content, and no license obligations beyond
the repository's own.
