# Test fixture provenance

## `netcdf_classic_dummy.nc`, `netcdf4_hdf5_dummy.nc`

Sourced from the Unidata `netcdf4-python` test corpus
(<https://github.com/Unidata/netcdf4-python/tree/master/test>) — `netcdf_dummy_file.nc`
and `issue1152.nc`, respectively. Used to exercise minimal CDF-1 classic and
NetCDF-4 / HDF5 backings.

## `ersst_v5_187001_cdf1.nc`

NOAA Extended Reconstructed Sea Surface Temperature (ERSST) v5, January 1870
monthly mean — a real published climate-science product. Sourced verbatim from
NOAA NCEI:

- URL: <https://www.ncei.noaa.gov/pub/data/cmb/ersst/v5/netcdf/ersst.v5.187001.nc>
- DOI: <https://doi.org/10.7289/V5T72FNM>
- Reference: Huang, B., et al. (2017), *Extended Reconstructed Sea Surface
  Temperature, Version 5 (ERSSTv5)*, J. Climate, 30, 8179–8205.
- License (per file metadata): "No constraints on data access or use."

The file is the un-modified upstream byte stream (`CDF\x01` magic, classic
CDF-1, 4 dimensions, 6 variables including `sst` and `ssta` at 2°×2°
resolution, 38 CF-1.6 / ACDD-1.3 global attributes).

## `ersst_v5_187001_cdf2.nc`, `ersst_v5_187001_cdf5.nc`

Re-encoded copies of `ersst_v5_187001_cdf1.nc` produced by the canonical
Unidata `netCDF4` Python library (which wraps `libnetcdf`'s `nccopy -k`):

```text
NETCDF3_64BIT_OFFSET   →  ersst_v5_187001_cdf2.nc   (CDF-2: 64-bit var begins)
NETCDF3_64BIT_DATA     →  ersst_v5_187001_cdf5.nc   (CDF-5: 64-bit nelems / dim lengths / vsize)
```

The values, dimensions, attributes, and variable structure are identical to
the upstream NOAA file — only the on-disk encoding differs. This lets the
header parser exercise the rare CDF-2 / CDF-5 width paths against real
model-derived content rather than hand-crafted bytes. Reproduced via the
`build_fixtures.py` script in this directory.

> CDF-5's *extended numeric types* (`UByte`, `UShort`, `UInt`, `Int64`,
> `UInt64`) are not exercised by these fixtures because the source CDF-1 file
> contains none — those types are covered by the unit tests in
> `crates/fieldglass-netcdf/src/classic.rs`.

## Value-decode oracles (`*.values.json`)

`netcdf_classic_dummy.nc.values.json` and `ersst_v5_187001_cdf1.nc.values.json`
are the value-decode targets for classic NetCDF value decode (#108). Each
records, per variable, what the canonical Unidata `netCDF4` library (which
wraps `libnetcdf`) decodes from the on-disk bytes: `nc_type`, shape,
dimensions, fill value, present/missing counts, value statistics, and a few
anchored samples in C (row-major / on-disk) order. Samples are the *raw*
on-disk values (fills included) so a decoder can match the exact sequence,
including masked positions. Once #108 reads each variable from its `begin`
offset, the decoded array must reproduce these numbers.

The two fixtures together cover the decode matrix: every `nc_type`
(`char` / `int` / `float` / `double`), every layout (scalar, fixed 1-D,
multi-dimensional, and unlimited-dimension *record* variables — empty here
since `numrecs = 0`), default fills (`crs` = `NC_FILL_INT`), explicit
`_FillValue`s (`z` = -9999.9), and real masked climate data (ERSST `sst`:
5032 of 16020 points are the -999 fill). The ERSST CDF-2 / CDF-5 fixtures
decode to byte-identical values, so the single CDF-1 oracle covers all three.

Regenerate with `python3 tools/regenerate-netcdf-oracles.py` from the repo
root (needs `netCDF4`); the committed JSON means the Rust suite needs no
netCDF4 at runtime. `tests/classic_value_targets.rs` pins the type/shape
matrix the decode builds on; the value numbers are checked once #108 lands.

## HDF5 deep-parse fixtures (`hdf5_v1_symboltable.h5`, `hdf5_v2_linkinfo.h5`)

Synthetic HDF5 files built with `h5py` (wraps libhdf5) as targets for the
NetCDF-4 / HDF5 deep-parse chain — object-header walker (#37), group/link
traversal (#38), dataspace + datatype decoders (#39), attribute decoder (#40),
and dataset value decode (#121), under the #33 umbrella. Built and
oracle-dumped by `tools/build_hdf5_fixtures.py` (run from the repo root; needs
`h5py`). `track_times=False` keeps object headers timestamp-free for
reproducibility.

The two files deliberately exercise the **two on-disk group layouts** #38 must
handle:

- `hdf5_v1_symboltable.h5` (`libver='earliest'`): superblock v0, **v1** object
  headers, **symbol-table** groups (local heap + B-tree v1 → `SNOD` nodes), no
  `OHDR` signature. The legacy layout. Also carries a chunked + gzip + shuffle
  dataset (`compressed`) whose chunk index is a **version-1 B-tree** (Data Layout
  v3) — the storage path #121 value decode reads end to end (B-tree chunk walk +
  filter-pipeline reverse). The v2 fixture's `chunked` dataset uses the newer
  version-4 chunk index instead, so the two cover both index styles.
- `hdf5_v2_linkinfo.h5` (`libver='v110'`): superblock v3, **v2** object headers
  (`OHDR`), **link-info** groups, a chunked + gzip + shuffle dataset (#121
  filter pipeline), and a 12-attribute dataset that forces **dense** attribute
  storage (fractal heap `FRHP` + B-tree v2, #40).

Both carry the same matrix: the datatype set (#39: signed int little- and
big-endian, `float32`, `float64`, fixed-length string), the dataspace set
(scalar, simple 1-D / 2-D, and an unlimited `H5S_UNLIMITED` max dim — stored
chunked, as HDF5 requires), global + per-dataset attributes (#40, numeric and
string), contiguous storage, and an unwritten dataset with an explicit fill
value (#121).

Each fixture has a sibling `*.h5.oracle.json` (the decode/parse target): the
superblock version, object-header style, raw layout markers (`OHDR` / `SNOD` /
`FRHP`), global attributes, the root-group child list (== `h5dump -n`), and per
dataset the datatype, dataspace (dims + max dims), storage layout + filters,
fill value, attributes, and value statistics + samples. These are what the
chain must reproduce; deep parsing isn't implemented yet, so they're staged
references, with `tests/hdf5_deep_parse_targets.rs` pinning the layout facts
verifiable today (superblock + `OHDR`/`SNOD`/`FRHP` markers).

> The bundled real NetCDF-4 file `netcdf4_hdf5_dummy.nc` remains the "library
> wrote it" example; these two add controlled coverage of both group layouts
> and the datatype / storage / attribute matrix.

## Multi-level B-tree v2 fixture (`hdf5_btreev2_multilevel.h5`)

A synthetic `h5py` (libhdf5) file whose `many_attrs` dataset carries 700 dense
attributes — enough that the attribute name-index **version-2 B-tree grows to
depth 2** (an internal-node tree, not a single leaf). It targets the multi-level
B-tree walk: the doubling-table heap support added for the GOES-16 file (#187)
handles a file's *storage*, but a metadata-heavy file's *index* spills into
internal B-tree nodes first, which the reader previously refused. A real
operational file (e.g. ERA5 / MERRA-2 / CMIP6, #123) hits this before it needs
child indirect heap blocks. Built and oracle-dumped by
`tools/build_hdf5_fixtures.py` (`track_times=False` for reproducibility).

Each attribute is `a{i:04d} -> int32 i`, so the sibling `*.h5.oracle.json` records
the rule, the attribute count, the measured B-tree depth, and a few sampled
values rather than dumping 700 entries; `tests/hdf5_attributes.rs` reads every
attribute back and checks it against the generated expectation. Part of #33.

## Child-indirect fractal-heap fixture (`hdf5_child_indirect.h5`)

A synthetic `h5py` (libhdf5) file whose `many_attrs` dataset carries 512 dense
attributes of `int32[256]` (≈1 KiB each). That much dense storage fills every
direct-block row of the attribute fractal heap's doubling table and spills into a
**child indirect block** — the rows beyond `max_direct_block_size`, which the
reader previously refused with a clean `child indirect fractal-heap blocks not
supported` error. It is the real-libhdf5 backstop for the step after the
multi-level B-tree fixture: the metadata-heaviest corpus files (#123) reach this
once their *storage*, not just their *index*, outgrows one indirect block's
direct rows.

libhdf5 fills the full grid of direct blocks before it allocates a child indirect
block (the exact heap geometry — starting / max-direct block size, table width —
is libhdf5-version dependent and recorded in the oracle), so this fixture is
necessarily larger (~575 KiB) than the others; the hand-built
`crates/fieldglass-netcdf/src/hdf5/heap.rs` unit tests pin the exact byte layout
at no cost. The sibling `*.h5.oracle.json` records the attribute rule / count,
sampled names, and the parsed fractal-heap geometry (`cur_rows`,
`max_dblock_rows`, and the indirect / direct block counts that confirm a child
indirect block is populated). Built by `tools/build_hdf5_fixtures.py`
(`track_times=False` for reproducibility); `tests/hdf5_attributes.rs` reads every
attribute back. Part of #33.

## Version-4 chunk-index fixture (`hdf5_v4_chunk_index.h5`)

A synthetic `h5py` (libhdf5) file written with `libver='latest'` so libhdf5
selects the **version-4 data-layout message** and its newer chunk indexes, the
target for #216. It carries three chunked float datasets whose values are
`arange` (so the oracle is a rule):

- `single_chunk` — a 4×4 field in one 4×4 chunk, stored under the **Single
  Chunk** index (type 1), inline in the layout message with no external index.
- `fixed_array` — a fixed-shape 8×8 field in 4×4 chunks, stored under an
  **unfiltered Fixed Array** index (type 3, `FAHD` header + `FADB` data block).
- `single_chunk_filtered` — a gzip/shuffle single chunk. libhdf5 2.0 writes this
  with a data-layout message **version 5** (the unfiltered cases stay version 4),
  which post-dates the v3-spec format the reader decodes; it is a deliberate
  boundary case the reader must reject cleanly, tracked as a #216 follow-up.

The *filtered* Fixed Array is already covered by `hdf5_v2_linkinfo.h5`'s
`chunked` dataset. Built by `tools/build_hdf5_fixtures.py` (`track_times=False`
for reproducibility); `tests/hdf5_value_decode.rs` checks the decoded values
against `h5py`. Part of #216.

## Extensible-array chunk-index fixture (`hdf5_ea_chunk_index.h5`)

A synthetic `h5py` (libhdf5) file written with `libver='latest'` whose two
datasets have one unlimited dimension, so libhdf5 indexes their chunks with a
version-4 **Extensible Array** (target for #216). Values are `arange`:

- `ea_direct` (150 chunks) spans super blocks 0–3, whose data-block addresses
  libhdf5 stores directly in the extensible-array index block (no secondary
  block); the data blocks grow in size (16, 32, 32, 64, … elements) per the
  super-block doubling rule.
- `ea_secondary` (280 chunks) is large enough that libhdf5 allocates a
  **secondary block** for super block 4, exercising the reader's walk from the
  index block's secondary-block pointer to the data-block addresses beyond the
  direct slots.

The `hdf5_v2_linkinfo.h5` `record` dataset already covers the simplest tier: a
single chunk addressed directly in the index block with no data blocks. Built by
`tools/build_hdf5_fixtures.py` (`track_times=False` for reproducibility);
`tests/hdf5_value_decode.rs` checks the decoded values against `h5py`. Part of
#216.

## Filtered extensible-array chunk-index fixture (`hdf5_ea_filtered.h5`)

A synthetic `h5py` (libhdf5) file written with `libver='latest'` whose datasets
have one unlimited dimension **and** a filter (gzip + shuffle), so libhdf5
indexes their chunks with a version-4 **Extensible Array** whose elements are the
*filtered* form (client id 1: chunk address + on-disk size + filter mask, not the
address-only elements the unfiltered array stores). libhdf5 2.0 writes these
under a data-layout message **version 5**, which for the chunked class is encoded
byte-for-byte like version 4. Values are `arange`:

- `ea_filtered_iblock` (4 chunks) keeps every element directly in the
  extensible-array index block (no data blocks), covering the filtered
  index-block element read in isolation.
- `ea_filtered_direct` (150 chunks) spans super blocks 0–3 whose data blocks are
  addressed directly from the index block, covering filtered elements inside data
  blocks across the doubling walk.
- `ea_filtered_secondary` (280 chunks) is large enough that libhdf5 allocates a
  **secondary block** for super block 4, reached via the index block's
  secondary-block pointer.

The builder asserts every `EAHD` header in the file has client id 1, positively
confirming libhdf5 filtered the chunks (a client id 0 would mean the filter was
dropped and the fixture no longer exercises the filtered path). Built by
`tools/build_hdf5_fixtures.py` (`track_times=False` for reproducibility);
`tests/hdf5_value_decode.rs` checks the decoded values against `h5py`. Part of
#216.

## Implicit chunk-index fixture (`hdf5_implicit_index.h5`)

A synthetic `h5py` (libhdf5) file written with `libver='latest'` whose datasets
are fixed-shape, unfiltered, and **early-allocated**, so libhdf5 indexes their
chunks with the version-4 **Implicit** index (target for #216): every chunk of
the chunk grid is stored contiguously from one base address with no on-disk
index structure. The high-level `h5py` API always defers allocation (which
yields a Fixed Array), so the datasets are created through the low-level API
with `set_alloc_time(ALLOC_TIME_EARLY)`. Values are `arange`:

- `implicit` (8×8 in 4×4 chunks) is a square 2×2 chunk grid of four whole
  chunks.
- `implicit_partial` (5×7 in 4×4 chunks) is a 2×2 grid whose right and bottom
  chunks hang past the dataset bounds, exercising edge-chunk clipping on
  scatter.

The builder asserts the file contains no `FAHD`/`EAHD`/… markers, positively
confirming libhdf5 chose the implicit index rather than a Fixed or Extensible
Array. Built by `tools/build_hdf5_fixtures.py` (`track_times=False` for
reproducibility); `tests/hdf5_value_decode.rs` checks the decoded values against
`h5py`. Part of #216.

## Version-2 B-tree chunk-index fixture (`hdf5_v2_btree_index.h5`)

A synthetic `h5py` (libhdf5) file written with `libver='latest'` whose datasets
have **more than one unlimited dimension**, the case libhdf5 indexes with a
version-4 **version-2 B-tree** (chunk index type 5) rather than a fixed or
extensible array — both of which assume at most one growth dimension (target
for #216). Each B-tree record carries the chunk's scaled (chunk-grid) coordinate
directly, which the reader multiplies by the chunk edge to place the chunk.
Values are `arange`:

- `bt2` (4×4 in 2×2 chunks) is unfiltered, so its records are the type-10 form
  (address + scaled offsets).
- `bt2_multi` (8×8 in 2×2 chunks → 16 chunks) keeps several records per B-tree
  leaf.
- `bt2_filtered` (4×4 in 2×2 gzip+shuffle chunks) uses the filtered type-11
  form (address + on-disk size + filter mask + scaled offsets), whose size-field
  width the reader derives from the record width the B-tree advertises.

The builder asserts every chunk-index B-tree header (`BTHD`) is type 10 or 11
and that no `FAHD`/`EAHD` marker appears, positively confirming libhdf5 chose
the v2 B-tree rather than a Fixed or Extensible Array. Built by
`tools/build_hdf5_fixtures.py` (`track_times=False` for reproducibility);
`tests/hdf5_value_decode.rs` checks the decoded values against `h5py`. Part of
#216.

## Chunk-record fixtures (`hdf5_oversized_chunk.h5`, `hdf5_duplicate_chunk_records.h5`, `hdf5_shared_chunk_records*.h5`, `hdf5_conflicting_chunk_records*.h5`, `hdf5_off_grid_chunk_record.h5`, `hdf5_outside_chunk_record.h5`)

Nine small files for #837, each holding a `uint8` dataset `v` under a
version-1 chunk B-tree (`libver='earliest'`). Built by
`tools/build_hdf5_duplicate_chunk_fixture.py` with h5py 3.16.0 (libhdf5 2.0.0);
the build is reproducible byte for byte. `tests/hdf5_chunk_records.rs` decodes
all nine.

- `hdf5_oversized_chunk.h5` (19,814 bytes) is plain h5py output: shape `(1,)`
  holding `7`, `maxshape=(None,)`, one gzip chunk of 16 Mi elements. A chunk
  that large is legal on an extendable dataset. The oracle is h5py's read,
  `[7]`.
- `hdf5_duplicate_chunk_records.h5` (24,008 bytes) is that file with a chunk
  index appended by hand: a level-0 leaf of four entries, each naming the one
  stored chunk at origin 0, under a level-1 root whose four children all point
  at that leaf, with the layout message repointed at the root. That is 16
  records for one chunk. The nodes are padded to the 2,096 bytes libhdf5 reads
  a node at (room for 2K entries, K = 32). libhdf5 reads `[7]` and counts 16
  chunks; the `.oracle.json` records that read. Fieldglass reads `[7]`, reading the chunk once. It also seeds the
  NetCDF fuzz corpus.
- `hdf5_shared_chunk_records.h5` (22,952 bytes) is shape `(16, 1)` in gzip
  chunks of `(1, 16 Mi)` with only `[0, 0] = 7` written, so one chunk is
  stored, and a hand-built leaf naming that chunk at all sixteen origins
  `(i, 0)`. The format does not forbid two origins sharing storage. libhdf5
  reads sixteen 7s, and so does Fieldglass, inflating the chunk once. It also
  seeds the NetCDF fuzz corpus.
- `hdf5_shared_chunk_records_masks.h5` and `hdf5_shared_chunk_records_sizes.h5`
  (22,952 bytes each) are that file with record `i`'s filter mask raised by
  `2i` (bits above the one gzip filter) or its stored size by `i` bytes (past
  the end of the zlib stream). libhdf5 reads sixteen 7s from both. Fieldglass
  reads the first with the chunk inflated once, and refuses the second.
  **Known divergence from libhdf5** (#888): one stored chunk stated at sixteen
  sizes would decode differently under another pipeline (fletcher32 reads its
  checksum from the end), and reading each is the per-record cost again.
  ADR-0013's amendment records it. The masks file seeds the NetCDF fuzz corpus.
- `hdf5_conflicting_chunk_records.h5` (5,600 bytes) holds `[7, 9]` in
  unfiltered chunks of one element, with a hand-built leaf naming chunk A at
  origin 0, chunk B at origin 0, and chunk B at origin 1. **Known divergence
  from libhdf5.** libhdf5 2.0.0 reads `[9, 9]`, the last record at origin 0,
  and `[7, 9]` when the first two records are swapped: its answer depends on
  record order (and, across leaves, on its tree search), not on anything the
  file states. The HDF5 File Format Specification ("Version 1 B-trees") says
  "the range of values represented by child[i] is indicated by key[i] and
  key[i+1]" and, for chunk trees, that "the chunk described by key[i] is the
  least chunk in child[i]". Two equal keys name an empty range, so the index
  is malformed, and Fieldglass refuses it. The oracle records libhdf5's
  read, and ADR-0013 records the decision.
- `hdf5_conflicting_chunk_records_swapped.h5` (5,600 bytes) is the same with
  the first two records swapped. libhdf5 reads `[7, 9]`, which is the evidence
  that its answer depends on record order alone. Fieldglass refuses it, as it
  refuses the committed order.
- `hdf5_off_grid_chunk_record.h5` (5,600 bytes) holds `[1, 2, 3, 4]` in
  unfiltered chunks of two, with records at origins 0 and 1. Origin 1 is
  inside the shape but not a multiple of the chunk edge. libhdf5 refuses the
  read ("bad coordinate offset", recorded in the oracle), and so does
  Fieldglass.
- `hdf5_outside_chunk_record.h5` (5,600 bytes) holds `[7, 9]` with a third
  record at origin 5, wholly outside the shape, addressed past the end of the
  file. libhdf5 reads `[7, 9]` without looking it up, and Fieldglass skips it
  unread.

## Huge heap object fixtures (`netcdf4_huge_attributes.nc`, `hdf5_huge_link_name.h5`, `hdf5_shared_huge_attribute.h5`, `hdf5_huge_only_heaps.h5`)

Four files for #899 and #907, built by `tools/build_netcdf4_huge_attribute_fixture.py`
(reproducible byte for byte). In each, dense storage (a fractal heap indexed
by a version-2 B-tree) holds a message larger than the heap's 4 KB maximum
managed size, which libhdf5 stores as a *huge* object found through the heap's
huge-object B-tree (type 1, unfiltered).

- `netcdf4_huge_attributes.nc` (23,423 bytes) is written by netCDF-C 4.9.3
  through netCDF4-python 1.7.4 (`format="NETCDF4"`, HDF5 1.14.6): ten short
  global attributes and a 5,600-byte `history`, and one variable `t(x)` =
  `[1, 2, 3, 4]` with ten short attributes and a 5,000-byte `comment`.
- `hdf5_huge_link_name.h5` (8,642 bytes) is written by h5py 3.16.0 (libhdf5
  2.0.0, `libver='latest'`): a group `g` with nine short subgroups and one
  whose name is 5,000 characters.

- `hdf5_shared_huge_attribute.h5` (8,133 bytes) is written by h5py with
  `libver='latest'`: a dataset `v` with nine small attributes and a
  5,000-byte one, a huge object. The builder then repoints one small
  attribute's name-index record at the huge object's heap ID, leaving the
  B-tree checksum stale, so libhdf5 refuses the node on it, and since #2518
  Fieldglass does too: `region_reads` and the napi golden reach that
  checksum refusal, which leaves `v` out as damaged (#2403) while the file
  opens. Only the unit test in `hdf5.rs` covers the shape itself. It
  re-checksums the leaf first, so two records name one object, the shape
  that made a 1.9 MB file use 34 GB in review; Fieldglass reads the object
  once and refuses the second name.

- `hdf5_huge_only_heaps.h5` (209,787 bytes) is written by h5py with
  `libver='latest'` and holds fractal heaps of only huge objects, which
  libhdf5 gives no root block (#907): dataset `one` has a single 70,000-byte
  attribute (too big for its object header, so its attributes go dense at
  once), dataset `nine` has nine 5,000-byte attributes, and group `g` has
  nine links each named with 5,000 characters. Its oracle records each
  string as its first character and length.

All but the shared-attribute file have an `.oracle.json` holding what
netCDF4-python or h5py read back. `tests/hdf5_huge_objects.rs` checks the
attributes, `t`'s values and the links against them, and that the
shared-attribute file reads its huge object once;
`crates/fieldglass/tests/huge_heap_objects.rs` opens the NetCDF file and the
huge-only file through `Session`.

## Shared symbol-table fixtures (`hdf5_shared_group_name.h5`, `hdf5_shared_snod.h5`)

Two small files for #901, built by `tools/build_hdf5_shared_snod_fixture.py`
(reproducible byte for byte) from one h5py 3.16.0 file (libhdf5 2.0.0,
`libver='earliest'`): a root group of eight datasets, one named with 2,000
`L` characters, all in one symbol-table node (`SNOD`) of a version-1 group
B-tree.

- `hdf5_shared_group_name.h5` (7,448 bytes) points a second `SNOD` entry's
  name offset at the long name, so two members share one name in the local
  heap. h5py lists both. Fieldglass refuses the group, reading the name once.
- `hdf5_shared_snod.h5` (7,512 bytes) appends a group B-tree leaf whose two
  entries both name the one `SNOD`, and repoints the group at it. libhdf5
  refuses it (it reads the appended node at its full allocated size).
  Fieldglass refuses the second reference.

A valid group gives each node and name its own storage; the issue's version
of the second shape, 8,192 references to one `SNOD`, made a 197 KB file use
3.85 GB. `tests/hdf5_shared_snod.rs` checks both refusals through a
recording source.

## Shared block fixtures (`hdf5_shared_continuation.h5`, `hdf5_shared_attribute_storage.h5`, `hdf5_shared_link_storage.h5`, `hdf5_shared_local_heap.h5`, `hdf5_deep_group_chain.h5`, `hdf5_deep_group_chain_tracked.h5`, `hdf5_deep_group_chain_unordered.h5`, `hdf5_deep_group_chain_float_attributes.h5`, `hdf5_hard_linked_dense_attributes.h5`, `hdf5_deep_group_chain_past_name_cap.h5`, `hdf5_btree_in_two_roles.h5`)

Seven files for #921 and one for #1005, built by `tools/build_hdf5_shared_block_fixtures.py`
(reproducible byte for byte) from h5py 3.16.0 files (libhdf5 2.0.0). In the
first four, many objects or groups name one stored block, which a valid file
gives to one object alone; the builder patches h5py's output and recomputes
every version-2 object-header checksum it touches. `--scale K` builds the same
shapes with `K` times the objects, for measuring.

- `hdf5_shared_continuation.h5` (360,520 bytes, `libver='earliest'`): 256
  datasets, each of whose version-1 headers turns its free-space message into
  a continuation to one appended 256 KiB chunk of NIL messages. libhdf5 opens
  the first dataset and refuses the second ("incorrect number of chunks after
  deserializing object header chunk"). Since #2403 Fieldglass does the same:
  it lists the first and leaves the other 255 out as damaged, refusing the
  chunk before it reads it again.
- `hdf5_shared_attribute_storage.h5` (329,003 bytes, `libver='latest'`):
  dataset `owner` holds 64 attributes of 3,000 bytes in dense storage. 256
  datasets point their Attribute Info message at its fractal heap and name
  B-tree. h5py lists the 64 attributes on every one.
- `hdf5_shared_link_storage.h5` (122,964 bytes, `libver='latest'`): group
  `owner` holds 64 hard links, named with 1,000 characters, to one dataset, in
  dense storage. 256 groups point their Link Info message at its heap and
  B-tree. h5py lists the 64 members of every one.
- `hdf5_shared_local_heap.h5` (265,848 bytes, `libver='earliest'`): the root
  holds a dataset named with 60,000 `L` characters and 128 groups. Each group
  points its symbol-table message at the root's local heap, and its one entry
  at the long name and the long-named dataset. h5py lists every group's one
  member.
- `hdf5_deep_group_chain.h5` (212,863 bytes, `libver='latest'`): 600 nested
  groups named with 200 characters, and a dataset `v` = `[0, 1, 2, 3]` at the
  bottom. A valid file, not patched; h5py visits all 601 objects.
- `hdf5_deep_group_chain_tracked.h5` (254,923 bytes, `libver='latest'`): the
  same chain, with every group, the root included, made with
  `track_order=True`, so each tracks the creation order of its links, as
  every group netCDF-C writes does. A valid file, not patched. Listing it
  keeps each group's order by its name and parent, not by its path, which
  cost 36 MB of path copies (#2752).
- `hdf5_deep_group_chain_unordered.h5` (254,923 bytes, `libver='latest'`):
  the tracked chain, with each group's one Link message, in a continuation
  chunk, patched to state no creation order: flag bit 2 cleared, the 8-byte
  field taken out, 8 zero bytes at the end to keep its size, and each
  chunk's checksum remade. libhdf5 never writes such a group; h5dump reads
  it and h5py visits all 601 objects. All 601 groups are reported under
  `hdf5.link.creation-order`, 100 listed and the rest counted, and a listed
  path is shown by its last 256 bytes. Building every path up front cost
  177 MB over 1,200 levels (#2752).
- `hdf5_deep_group_chain_float_attributes.h5` (212,863 bytes,
  `libver='latest'`): the 600-level chain, untracked, each group with a
  `float32` attribute `a` holding its level, whose datatype message
  (version 1) is patched to set byte-order bit 6, which version 3 first
  defines, and each header's checksum remade. h5dump reads it and h5py reads
  `a` as `float32`. Each of the 600 attributes is reported under
  `hdf5.datatype.float-byte-order`, 100 listed and the rest counted, and a
  listed path is shown by its last 256 bytes. Keeping each full path cost
  586 MB over 2,400 levels (#2752).
- `hdf5_hard_linked_dense_attributes.h5` (3,088 bytes, `libver='latest'`):
  dataset `v`, `[0, 1, 2, 3]` with twelve `int32` attributes `a00` to `a11` in
  dense storage, also linked as `w`. A valid file, not patched; h5py lists the
  twelve attributes under both names.
- `hdf5_deep_group_chain_past_name_cap.h5` (116,727 bytes, `libver='latest'`):
  100 nested groups named with 360 characters, and at the bottom a dataset
  `v` with 2,000 more hard links to it. A valid file, not patched; h5py visits
  all 101 objects. Its 2,001 path-qualified names come to 72 MB, past the
  64 MiB one listing holds, so Fieldglass refuses it as
  `ArrayError::ListingTooLarge`, which says the file is fine and reaches a
  host as `unsupported`.
- `hdf5_btree_in_two_roles.h5` (8,133 bytes, `libver='latest'`): dataset
  `v`, `[0, 1, 2, 3]`, with nine `int32` attributes and a 5,000-byte one, so
  its dense storage holds a huge object and its fractal heap has a
  huge-object B-tree (type 1). The builder points the Attribute Info
  message's name-index address at that B-tree too and recomputes the header
  checksum. One tree is then named in two roles by one object. Type 1 is no
  attribute index, so the file is corrupt, and Fieldglass refuses it as
  `Parse` (a host's `decode`), not as a shared store (#1005). Since #2403
  that is damage to `v`'s attribute storage, which leaves `v` out as
  `unreadable_metadata` and opens the file. h5py 3.16.0
  (libhdf5 2.0.0) opens `v` and then crashes with a segmentation fault
  listing its attributes, so it is no oracle for the values; it does not read
  the file as valid either.

Read once per object, the shared block made the listing's cost grow with the
number of objects times the block: the attribute file resolved at 103 MB of
RSS, and at four times the objects 403 MB. Fieldglass now claims every block a
whole-file listing reads and refuses a second claim from another object, so it
refuses the first four and reads each shared block at most twice.

**Known divergence from libhdf5.** libhdf5 reads the attribute, link and
local-heap files, giving every object the shared contents. The specification
implies one owner without forbidding a second: the Attribute Info and Link
Info messages name "the fractal heap" storing the object's dense attributes
or links, and a group stores its link names in "the group's local heap"
(HDF5 File Format Specification version 3, "Attribute Info Message", "Link
Info Message", "Local Heaps"). So, unlike two members sharing a name (#901),
these files are not malformed by any rule the specification states. No writer
produces one, and reading the shared block once per object is what makes a
small file expensive, so Fieldglass refuses them as a robustness policy. The
refusal reaches a host as `unsupported`, saying the file is fine.
The continuation file is not a divergence: libhdf5 refuses it too.
ADR-0016 records the decision.
`tests/hdf5_shared_blocks.rs` checks each refusal, how often the block is
read, and the listing's peak heap; the chain lists at 1.3 MB of peak heap
where it took 73 MB, and the hard-linked file lists both names with all twelve
attributes.

## Local heap segment fixtures (`hdf5_local_heap_short.h5`, `hdf5_local_heap_unterminated.h5`)

Two files for #908, built by `tools/build_hdf5_local_heap_fixture.py`
(reproducible byte for byte) from one h5py 3.16.0 file (libhdf5 2.0.0,
default earliest format) with datasets `alpha` and `beta`. Its root local
heap's 88-byte data segment holds `alpha` at offset 8 and `beta` at 16. The
builder patches the heap header's data segment size (and sets the free-list
head to 1, `H5HL_FREE_NULL`):

- `hdf5_local_heap_short.h5` (2,072 bytes): size 16, so `beta`'s offset is at
  the segment's end. libhdf5 refuses it ("unable to offset into local heap
  data block"); so does Fieldglass.
- `hdf5_local_heap_unterminated.h5` (2,072 bytes): size 24, with `beta`'s
  terminator and padding overwritten (`betaxxxx`) and a terminator written at
  offset 24, the first byte past the segment. **Known divergence from
  libhdf5.** The HDF5 File Format Specification ("Local Heap") defines a name
  as a string in the heap's data segment, so one that runs past the
  segment's end is malformed. libhdf5 2.0.0 lists it anyway as `betaxxxx`;
  Fieldglass refuses it.

Each `.oracle.json` records libhdf5's outcome. `tests/hdf5_local_heap.rs`
checks both refusals and that no read starts at or past the segment's end.
ADR-0014 records the decision.

## Soft link fixtures (`hdf5_soft_links_earliest.h5`, `hdf5_soft_links_latest.h5`)

Two files for #914, built by `tools/build_hdf5_soft_link_fixture.py` with h5py
3.16.0 (libhdf5 2.0.0), reproducible byte for byte. Each root holds the
`float32` datasets `a` (`[0, 1, 2]`), `m` (`[10 … 13]`) and `z`
(`[20 … 24]`), a soft link `s` to `/a` and a dangling soft link `d` to
`/nope`: `hdf5_soft_links_earliest.h5` in the default (earliest) format, a
symbol-table group whose soft-link entries have cache type 2 and an undefined
header address, and `hdf5_soft_links_latest.h5` with `libver='latest'`, link
messages. In the earliest-format file the symbol-table node keeps its entries
sorted by name (`a`, `d`, `m`, `s`, `z`), so one hard link sits between the
soft links and one after both: a reader that stops at the first soft link
instead of skipping it lists only `a` (#919). Each oracle records what h5py lists and which members are
hard links; `tests/hdf5_soft_links.rs` checks that both list `a`, `m` and `z`
and decode all three.

## Userblock fixtures (`hdf5_userblock_{earliest,latest}.h5`, `hdf5_no_userblock_{earliest,latest}.h5`)

Four files for #936, built by `tools/build_hdf5_userblock_fixtures.py` with
h5py 3.16.0 (libhdf5 2.0.0), reproducible byte for byte. Each root holds a
contiguous `float32` `v` [4, 5] with a numeric and a fixed-length string
attribute, on the dimension scales `y` and `x` (so `DIMENSION_LIST` sends the
reader into the global heap), and a chunked, deflated `int16` `c` [6, 8]. The
`hdf5_userblock_*` files are written with `userblock_size=512`, and the builder
then writes a text header into the userblock; the `hdf5_no_userblock_*` twins
are the same content without one. `earliest` is the default format
(superblock version 0), `latest` is `libver='latest'` (version 3).

In the userblock files the signature is at byte 512 and the superblock's
stored Base Address is 512 too; every other address is relative to it. libhdf5
takes the signature's offset as the base when the stored field differs
(`H5F__super_read`), and the reader does the same without reading the field.
Each oracle records the signature offset, the stored base, the members, every
value and `v`'s dimension names as h5py reads them back.
`tests/hdf5_userblock.rs` checks that each userblock file lists and decodes
exactly as its twin and as the oracle, and the umbrella's
`tests/hdf5_userblock.rs` does the same through `Session::open`.
`tests/hdf5_dimension_scales.rs` patches `hdf5_no_userblock_earliest.h5`'s
global heap for #1557; the known divergence from libhdf5 it records is under
the variable-length string attribute fixtures below.

## Offset and length size fixtures (`hdf5_sizes_o8_l4.h5`, `hdf5_sizes_o4_l8.h5`)

Two files for #922, built by `tools/build_hdf5_size_fixtures.py` with h5py
3.16.0 (libhdf5 2.0.0), reproducible byte for byte. Both are in the earliest
format (`set_libver_bounds(EARLIEST, V18)`, superblock version 0), with Size of
Offsets and Size of Lengths set by `fcpl.set_sizes` to (8, 4) and (4, 8).
Without the explicit bounds h5py writes a version-2 superblock and no
version-1 B-tree, so the builder checks the version byte.

Each root holds 15 datasets, more than one symbol-table node holds, so the
group B-tree has several keys. `many_attrs` gets 30 attributes after later
objects are written, so its header needs a continuation (the oracle records
the chunk count). `v` is gzip-chunked with an unlimited first dimension, and
dimension scales `time` and `x` are attached, so its `DIMENSION_LIST` lives in
the global heap. A nested group `g` holds `inner`, and a group `t` that tracks
creation order holds `tracked`: its link info message has an 8-byte maximum
creation index, which the reader used to read at Size of Lengths. Each oracle
records what h5py reads: values, shapes, maxima, dimension labels and
attributes.

**Known divergence from libhdf5.** `time` was created with `maxshape=(None,)`.
In the (8, 4) file its maximum is stored as `0xFFFF_FFFF`, and h5py reads it
back as 4294967295 rather than unlimited. Fieldglass reads it as unlimited.
**Known divergence from the specification.** The specification's "Symbol
Table Entry" table gives the link-name offset as Size of Offsets; libhdf5 and
Fieldglass read it at Size of Lengths. ADR-0015 records both, with the
field-by-field audit. `tests/hdf5_offset_length_sizes.rs` checks the listing,
values, dimensions and attributes against the oracles.

## B-tree K fixtures (`hdf5_btree_k_sb1.h5`, `hdf5_btree_k_sb2.h5`)

Two files for #920, built by `tools/build_hdf5_btree_k_fixtures.py` with h5py
3.16.0 (libhdf5 2.0.0). `hdf5_btree_k_sb1.h5` is reproducible byte for byte.
`hdf5_btree_k_sb2.h5` is not: libhdf5 stamps the superblock extension's object
header with the creation time whatever `set_obj_track_times` says, so a rebuild
differs in those four timestamps and the header's checksum. Both are written
with `H5Pset_sym_k(32, 8)` and `H5Pset_istore_k(64)`, so a node may hold 16
symbol-table entries, 64 group B-tree children and 128 chunk B-tree children,
against 8, 32 and 64 at the defaults. h5py wraps neither call, so the builder
makes them through `ctypes` on the libhdf5 h5py loaded (found in
`/proc/self/maps`; a second copy of the library would not know h5py's
property-list IDs).

`hdf5_btree_k_sb1.h5` uses `set_libver_bounds(EARLIEST, V18)`; a non-default
indexed-storage K makes that a version-1 superblock, which states all three K
values. Its root holds `v` (100 `i4` values in one-element chunks, all in one
chunk B-tree node), twelve empty groups and `wide`, a group of 296 soft links,
so its symbol-table nodes hold up to 16 entries and its group B-tree node 36.
`hdf5_btree_k_sb2.h5` uses `set_libver_bounds(V18, V18)`: a version-2
superblock whose extension carries a B-tree 'K' Values message, holding the
same `v`. Its groups are new-style, so only the chunk node uses K.

Each oracle records what h5py reads and the fullest node of each kind, found
by scanning for node signatures; the builder checks each is past the default
2K. `tests/hdf5_btree_k.rs` reads both, then patches the version-1 file's K to
the smallest value that holds its fullest node, and to one less, to show each
of the three walkers caps at exactly 2K. All three counts are even, so the
smaller K is exactly full and a `>=` where `>` belongs would fail.

**Reading of the specification.** The superblock table says Group Leaf Node K
bounds "each leaf node of a group B-tree". libhdf5 uses it for symbol-table
nodes only, as the specification's "Symbol Table Nodes" section does, and
bounds every level of the group B-tree by Group Internal Node K. Fieldglass
does the same; the other reading would refuse libhdf5's own default files,
whose level-0 group nodes exceed 8 entries once a group has a few dozen
members.

**Known divergence from libhdf5.** libhdf5 refuses a version-0 or -1
superblock that states a zero Group Leaf or Group Internal Node K when the
file opens. Fieldglass refuses only a non-empty node bounded by a zero K, so
such a file whose symbol-table groups are all empty lists, as empty. No value
is misread.

## NetCDF-4 dimension-scale fixture (`netcdf4_dimscale.nc`)

A small NetCDF-4 file written with the canonical Unidata `netCDF4` library (which
wraps `libnetcdf` / libhdf5) as the target for dimension-scale resolution
(#174, under #33; decision 0003). Unlike the two `hdf5_*` fixtures — which are
pure `h5py` and carry **no** dimension scales — this lays down the real
`CLASS = "DIMENSION_SCALE"` / `DIMENSION_LIST` / `_Netcdf4Dimid` machinery, so it
exercises the semantic layer that maps HDF5 dimension scales to named netCDF
dimensions and resolves each variable's ordered dimension list. Built by
`tools/build_netcdf4_dimscale_fixture.py` (run from the repo root; needs
`netCDF4`).

It covers every classification the resolver makes: an **unlimited** dimension
with a coordinate variable (`time`), regular coordinate variables (`lat` /
`lon`), a **pure dimension** with no coordinate variable (`nv` — the
`"This is a netCDF dimension but not a netCDF variable."` placeholder), a
multi-dimensional **data variable** whose `DIMENSION_LIST` must resolve to
ordered names (`temperature(time, lat, lon)`), and a variable that references the
pure dimension (`lat_bnds(lat, nv)`).

The sibling `netcdf4_dimscale.nc.oracle.json` is `ncdump -h` in JSON form: per
dimension its length and unlimited flag; per variable its netCDF type, ordered
dimension names, and whether it is a coordinate variable. `nc_type` is the
canonical netCDF type name (matching the Rust reader's `NcType::name()`), not the
numpy alias. `tests/hdf5_dimension_scales.rs` pins the resolver against it.

## NetCDF-4 unsupported-datatype fixture (`netcdf4_unsupported_type.nc`)

A small NetCDF-4 file written with the canonical Unidata `netCDF4` library that
mixes variables the reader decodes with variables it does not, the target for
#550. `hdf5/datatype.rs` maps three HDF5 datatype classes onto `NcType` —
fixed-point, IEEE floating point, fixed-length string — and files carrying a
compound or variable-length variable alongside ordinary fields are routine:
station-record files, OMI / TROPOMI granules, anything written through
`nc_def_compound`. One such dataset used to fail metadata resolution for the
whole file. Built by `tools/build_netcdf4_unsupported_type_fixture.py` (run from
the repo root; needs `netCDF4`).

It carries, in this creation order:

- `station_info(station)` — an HDF5 **compound** datatype (class 6),
- `visits(station)` — an HDF5 **variable-length** datatype (class 9),
- `time(time)` — a plain `double` coordinate variable,
- `temperature(time)` — a plain `float` data variable,
- `station` — a pure dimension with no coordinate variable.

The two undecodable datasets are written **first** on purpose, so both take a
lower whole-file dataset index than `temperature`. That index space is the one
`decode_variable_raw` walks, so skipping a dataset must leave a hole rather
than close one; `tests/hdf5_unsupported_datatype.rs` proves it by decoding
`temperature` through the `decode_index` the resolver reports for it and
comparing the values against the oracle.

The sibling `netcdf4_unsupported_type.nc.oracle.json` is `ncdump -h` in JSON
form, as for `netcdf4_dimscale.nc`, plus a `decodable_datatype` flag per
variable (`false` for the compound and vlen ones) and the `time` /
`temperature` values. A user-defined type is reported by its kind
(`"compound"`, `"vlen"`, `"enum"`) where a plain variable reports its netCDF
type name.

## NetCDF-4 string-coordinate fixture (`netcdf4_string_coordinate.nc`)

A small NetCDF-4 station file written with the canonical Unidata `netCDF4`
library (netCDF4-python 1.7.4, netCDF-C 4.9.3, HDF5 1.14.6), the target for
#2273. Built by `tools/build_netcdf4_string_coordinate_fixture.py` (run from
the repo root; needs `netCDF4`). It rebuilds byte for byte.

It carries `station(station)`, a variable-length string coordinate variable
holding three station names; `x(x)`, a `float` coordinate variable of length
4; and `v(station, x)`, a `float` data variable. `station` and `x` each have
ten attributes besides the dimension-scale ones, the last a 5,000-byte
`comment`, so their attributes are in dense storage with the comment a huge
heap object. The reader's tests in `src/hdf5.rs` repoint a scale's `CLASS`
record at that object to reach the heap-object cap.

The reader declines a variable-length string dataset for its type. Before
#2273 it then read `v`'s `DIMENSION_LIST` reference to `station` as damage.
The sibling `netcdf4_string_coordinate.nc.oracle.json` is what netCDF4-python
reads back: dimensions `station` (3) and `x` (4), and `v` on `station` and
`x`. `crates/fieldglass/tests/damaged_dimension_list.rs` checks the same
axes and lengths through `Session`, written out in the test rather than read
from the JSON.

## NetCDF-4 nested-group fixture (`netcdf4_grouped.nc`)

A small grouped NetCDF-4 file written with the canonical Unidata `netCDF4`
library, the target for nested-group resolution (#219). Where `netcdf4_dimscale.nc`
lives entirely in the root group, this lays out a Sentinel-5P-style tree so the
resolver must descend into groups and present objects with path-qualified names:

- a **root** dimension + coordinate variable (`time`) that stays bare-named,
- a nested group `/PRODUCT` with its own `scanline` / `ground_pixel` dimensions
  and variables (`/PRODUCT/latitude`, `/PRODUCT/longitude`, `/PRODUCT/qa_value`),
- `/PRODUCT/qa_value`, whose `DIMENSION_LIST` mixes the **ancestor** root `time`
  dimension with its own group's dimensions — the netCDF scoping rule that a
  dimension is visible to its group and all descendants,
- a **two-level** group `/PRODUCT/SUPPORT_DATA` whose `surface_altitude` variable
  is path-qualified through both levels.

The sibling `netcdf4_grouped.nc.oracle.json` path-qualifies every object exactly
as the Rust reader does (a root object keeps its bare name; a nested one is its
group's leading-slash path plus `/name`), with each variable's dimension names
qualified by the group that *defines* each dimension. Built by
`tools/build_netcdf4_grouped_fixture.py` (run from the repo root; needs `netCDF4`);
`tests/hdf5_nested_groups.rs` pins the resolver and the decode path against it.

## NetCDF-4 group, storage-layout and fetch-plan fixture (`netcdf4_group_layouts.nc`)

A small NetCDF-4 file written with the Unidata `netCDF4` library, with one
dataset added by `h5py`, the target for the public group listing, storage
description and fetch plans (#2059). It holds:

- attributes on the root and on three nested groups, `/forecast`,
  `/forecast/surface` and `/empty`, a group with no variables;
- `field`, chunked 1 × 3 × 4 over an unlimited `time` axis, deflate level 4
  behind shuffle, whose second time step is written only in its first row of
  chunks, so two of its chunks are never stored;
- `contig` and `/forecast/surface/elevation`, contiguous;
- `/forecast/t2m`, chunked 3 × 8 with fletcher32, shuffle and deflate;
- `compact_flags`, a compact dataset, which netCDF-C cannot write, added with
  `h5py` and written with no modification time so a rebuild gives the same
  bytes.

The sibling `netcdf4_group_layouts.nc.oracle.json` is read back with both
libraries: each group's path and attributes with netCDF4-python, and each
dataset's shape, maximum shape, layout, chunk shape, filters and stored chunks
(address and size, from `H5Dget_chunk_info`) with h5py. It also records, from
netCDF4-python, the global attribute names of `ersst_v5_187001_cdf1.nc` and
the shapes and unlimited axes of `record_mixed_cdf1.nc`. Built by
`tools/build_netcdf4_group_layouts_fixture.py` (run from the repo root; needs
`netCDF4`, `h5py` and `numpy`) with netCDF4 1.7.4 (libnetcdf 4.9.3, HDF5
1.14.6) and h5py 3.16.0 (HDF5 2.0.0). Self-generated, so there is no upstream
provenance or licensing constraint. `tests/groups_storage_plans.rs` pins the
reader against it.

## Projected-grid fixtures (`wrf_lambert.nc`, `wrf_polar.nc`, `wrf_mercator.nc`, `wrf_latlon.nc`, `goes_geostationary.nc`, `goes_geostationary_classic.nc`, `goes_geostationary_metres.nc`)

Targets for projected-grid geolocation (#168, #220, and #226; decision 0004) — regular
grids in a projected CRS, rendered through the analytic-inverse warp (Model A).
All are self-generated by `tools/build_netcdf_projected_fixtures.py` (run from
the repo root; needs `netCDF4` + `numpy`), so there is **no upstream provenance
or licensing constraint**. They are deliberately tiny toy grids; the official
NOAA GOES and a real `wrfout` subset belong to the bundled corpus (#123).

The coordinate geometry is generated with *independent* NumPy implementations of
the standard projection formulas — Snyder Lambert Conformal Conic, Snyder polar
stereographic, spherical Mercator, and the GOES-R PUG fixed-grid algorithm — so
the Rust projectors reproducing it is a genuine cross-language check rather than
a tautology.

- `wrf_lambert.nc` (classic NetCDF-3) is a WRF `wrfout`-style file: the Lambert
  projection lives in **global attributes** (`MAP_PROJ = 1`, `TRUELAT1` /
  `TRUELAT2`, `STAND_LON`, `MOAD_CEN_LAT`, `DX` / `DY`), and the 2-D `XLAT` /
  `XLONG` arrays are precomputed conveniences whose `(0, 0)` corner fixes the grid
  origin. The fixture adopts the projector's spherical Earth radius (6 371 229 m);
  real `wrfout` uses 6 370 000 m — the same ~0.02 % approximation the GRIB Lambert
  path already makes.
- `wrf_polar.nc` and `wrf_mercator.nc` (#220) are the same `wrfout` shape with
  `MAP_PROJ = 2` (polar stereographic: `DX`/`DY` true at `TRUELAT1`, oriented
  along `STAND_LON`, hemisphere from `TRUELAT1`'s sign) and `MAP_PROJ = 3`
  (Mercator: uniform projected metres, geolocated from the `XLAT`/`XLONG`
  corner coordinates alone). They adopt the same 6 371 229 m sphere as
  `wrf_lambert.nc`, so the same ~0.02 % radius approximation against real
  `wrfout` applies — the oracle cross-check exercises the projection math, not
  that constant.
- `wrf_latlon.nc` (#226) is the same `wrfout` shape with `MAP_PROJ = 6`
  (unrotated lat-lon: `POLE_LAT = 90`, `POLE_LON = 0`). An unrotated domain is a
  plain regular geographic grid, so `DX`/`DY` are **degrees** (not metres) and
  the grid is geolocated from the `XLAT`/`XLONG` corner coordinates alone, like
  the Mercator fixture. A rotated domain (`POLE_LAT != 90`) is deliberately not
  fixtured — its geolocation is deferred (source-only), so there is nothing to
  cross-check.
- `goes_geostationary.nc` (NetCDF-4 / HDF5) is a GOES ABI-style file: a CF
  `grid_mapping` variable `goes_imager_projection`
  (`grid_mapping_name = "geostationary"`, GRS80 ellipsoid, `sweep_angle_axis =
  "x"`, GOES-East sub-satellite longitude) and 1-D `x` / `y` *radian* scan-angle
  coordinate variables stored as **scaled `int16`** (the real GOES encoding),
  exercising CF `scale_factor` / `add_offset`.
- `goes_geostationary_classic.nc` (#844, classic NetCDF-3) is the same dataset,
  written by the same function with `format="NETCDF3_CLASSIC"`. It has no oracle
  of its own; it exists so a test can overwrite one grid-mapping attribute in
  place. A classic header stores each `f64` big-endian and carries no checksum,
  whereas the HDF5 object header checksums its attributes, so the NetCDF-4 file
  cannot be edited that way. `crates/fieldglass/tests/non_finite_geometry.rs`
  sets `semi_major_axis`, `semi_minor_axis` and `perspective_point_height` to
  values that describe no camera and checks the slice is not placed. The napi
  characterization golden renders it identically to `goes_geostationary.nc`.
  The same test overwrites one axis's `units = "rad"` with `deg` and checks
  the mapping is declined (#966).
- `goes_geostationary_metres.nc` (#966, NetCDF-4) is the same grid with `x` /
  `y` in **metres**, stored unpacked as `f8` with `units = "m"`: the scan
  angles times `perspective_point_height`, which is PROJ's `+proj=geos`
  easting and northing and what satpy, pyresample and GDAL write. Its sibling
  `goes_geostationary_metres.nc.oracle.json` is **PROJ's own inverse** (the
  `proj` CLI, `+proj=geos +sweep=x`, PROJ 9.4.0 here) at every pixel, and the
  builder asserts it agrees with the NumPy fixed-grid transcription behind the
  radian oracle to 1e-9°. Building this one file needs PROJ installed.
  `tests/projected_grids.rs` checks the Rust projector against it, and
  `crates/fieldglass/tests/geostationary_units.rs` checks a `Session` places
  it where it places `goes_geostationary.nc`.

Each of the other six has a sibling `*.oracle.json` with the resolved projection parameters and
sampled `(i, j) ↔ (lat, lon)` geolocation. `tests/projected_grids.rs` resolves
the projection from the on-disk metadata and asserts the `fieldglass_core`
projector reproduces the oracle.

## Wind component-frame fixtures (`wrf_lambert_winds.nc`, `cfgrib_lambert_winds.nc`)

Targets for reading which way a wind pair's components run when no CF
`standard_name` states it plainly (#2199). Both are self-generated by
`tools/build_netcdf_vector_frame_fixtures.py` (run from the repo root; needs
`netCDF4` + `numpy`), which reuses the Lambert formulas of
`tools/build_netcdf_projected_fixtures.py`, so there is no upstream provenance
or licensing constraint. Both are on one 8 × 6 Lambert domain at 100 km whose
western edge is about 27° of longitude west of the cone's central meridian, so
grid-relative and earth-relative arrows differ by about 20° there.

- `wrf_lambert_winds.nc` (classic NetCDF-3) is `wrf_lambert.nc`'s `wrfout`
  shape with `U10` and `V10` beside `T2`. As in real WRF output, the winds carry
  `FieldType`, `MemoryOrder`, `description`, `units`, `stagger` and
  `coordinates`, and no `standard_name`. WRF writes them along the model grid.
- `cfgrib_lambert_winds.nc` (NetCDF-4) is shaped as cfgrib and xarray write a
  converted HRRR file: `y` and `x` dimensions, 2-D `latitude` and `longitude`
  named in each variable's `coordinates`, and `GRIB_*` attributes. `u10` and
  `v10` say `eastward_wind` and `northward_wind` beside `GRIB_uvRelativeToGrid
  = 1`, as cfgrib writes them for HRRR. `u10_earth` / `v10_earth` carry a flag
  of `0`, `u10_bad` / `v10_bad` a flag of `2` (no flag value), and `u_plain` /
  `v_plain` state no frame at all. The attribute set follows cfgrib's
  documented output; it was not written by cfgrib itself.

## Real GOES-16 ABI fixture (`goes16_abi_cmip.nc`)

The first **real operational** NetCDF-4 / HDF5 file in the corpus (#123) — a
small subset of a genuine NOAA GOES-16 ABI L2 Cloud & Moisture Imagery product:

- Product: ABI L2 CMIP, Mesoscale sector 1, band 13 (10.3 µm IR), GOES-East.
- Source object (immutable, in the public NOAA archive):
  `s3://noaa-goes16/ABI-L2-CMIPM/2023/001/18/`
  `OR_ABI-L2-CMIPM1-M6C13_G16_s20230011800281_e20230011800350_c20230011800425.nc`
- License: a work of the U.S. Government — **public domain**, no copyright. NOAA
  requests attribution to "NOAA/NESDIS, GOES-R Series."

Built by `tools/build_goes_real_fixture.py` (run from the repo root; needs
`netCDF4` + `numpy`; downloads the source object once). The script keeps a
`24 × 24` center window of the 500×500 grid plus the `goes_imager_projection`
grid mapping, the scaled-`int16` `x` / `y` scan-angle coordinates, and the
`CMI` / `DQF` fields; the dozens of ancillary scalar metadata variables are
dropped to keep the fixture byte-small. The raw on-disk `int16` / `int8` codes
are copied verbatim (auto-scaling off), so the genuine CF `scale_factor` /
`add_offset` / `valid_range` / `_FillValue` attributes and the real GRS80 /
sub-satellite-longitude projection parameters survive unchanged. `CMI` keeps the
real chunked + deflate storage, so the HDF5 value path decodes a real compressed
field end to end.

Unlike the synthetic `goes_geostationary.nc`, the attributes here are rich enough
that their dense storage spills into a fractal heap with an **indirect root
block** (a doubling table of direct blocks) — the structure real attribute-heavy
NetCDF-4 files use, exercised here for the first time.

The sibling `goes16_abi_cmip.nc.oracle.json` records the resolved projection
parameters, the `(i, j) ↔ (lat, lon)` geolocation (computed by an *independent*
NumPy transcription of the GOES-R PUG fixed-grid algorithm, so the Rust projector
reproducing it is a cross-language check), and the `CMI` brightness temperatures
`netCDF4` decodes (CF-unpacked, in Kelvin). `tests/goes_real_world.rs` asserts
the HDF5 backing, the dimension/variable resolution, the geolocation, and the
chunked-field value decode against it.

## CF packed-data fixture (`cf_packed_data.nc`)

Target for CF **data-variable** unpacking (#184): `scale_factor` / `add_offset`
+ `valid_range` applied to the rendered field, the way GOES `Rad`, MERRA-2, and
ERA5 store it as scaled `int16`. The companion projected fixtures above already
exercise the CF convention on *coordinate* arrays; this packs the data plane
itself.

Self-generated by `tools/build_netcdf_cf_packed_fixture.py` (run from the repo
root; needs `netCDF4` + `numpy`), so there is **no upstream provenance or
licensing constraint** — a tiny `3 × 4` toy grid. `temp(lat, lon)` is a scaled
`int16` carrying `scale_factor = 0.0625` (a power of two, hence exact in both
float32 and float64), `add_offset = 250`, `_FillValue = -9999`, and
`valid_range = [0, 10000]`, plus 1-D `lat`/`lon` coordinates.

The sibling `cf_packed_data.nc.oracle.json` records both the raw on-disk codes
(only `_FillValue` masked) and the physical values `netCDF4` produces with auto
mask+scale on — the CF unpacking the Rust decode + `unpack_cf_data` must
reproduce. `tests/cf_packed_data.rs` asserts both stages against it.

## CF `missing_value` fixtures (`missing_value_classic.nc`, `missing_value_nc4.nc`)

Target for `missing_value` masking: libnetcdf masks a point equal to either
`_FillValue` **or** the CF `missing_value` attribute. `temp(y, x)` is an `int16`
marking gaps with a distinct `_FillValue` and a scalar `missing_value`, points
hitting each. The same logical field is bundled in both on-disk encodings —
classic NetCDF-3 (`…_classic.nc`) and NetCDF-4 / HDF5 (`…_nc4.nc`) — so each
decode backing is exercised end-to-end.

Self-generated by `tools/build_netcdf_missing_value_fixture.py` (run from the
repo root; needs `netCDF4` + `numpy`), so there is **no upstream provenance or
licensing constraint** — a tiny `2 × 3` toy grid. The shared
`missing_value.oracle.json` records the masked array `netCDF4` produces with
auto-mask on; `tests/missing_value.rs` asserts both backings reproduce it.

## Real NOAA OISST v2.1 fixture (`oisst_avhrr_v2.nc`)

The second **real operational** NetCDF-4 / HDF5 file in the corpus (#123) — a
tiny window subset of a genuine NOAA/NCEI Optimum Interpolation Sea Surface
Temperature analysis:

- Product: OISST v2.1, AVHRR, daily 1/4° global, 2025-01-01.
- Source object (immutable, in the public NOAA CDR archive):
  `s3://noaa-cdr-sea-surface-temp-optimum-interpolation-pds/`
  `data/v2.1/avhrr/202501/oisst-avhrr-v02r01.20250101.nc`
- License: a NOAA Climate Data Record produced by NOAA/NCEI — a work of the
  U.S. Government, **public domain**, no copyright. Attribution: NOAA/NCEI.

Built by `tools/build_oisst_real_fixture.py` (run from the repo root; needs
`netCDF4` + `numpy`; downloads the source object once). The script keeps a
`32 × 32` Hudson Bay window (rows 592–624, cols 1112–1144) of the global grid —
a January high-latitude scene chosen so all three real behaviors appear at
once: land and sea ice fill the `sst` mask (~1/3 of the window), while the rest
carries near-freezing water and the `ice` field genuine sea-ice concentrations.
It retains the `sst` and `ice` fields plus the `time` / `zlev` / `lat` / `lon`
coordinate variables; the dozens of ancillary attributes that name the full grid
extent are dropped or noted as a window subset in `history`. The raw on-disk
`int16` codes are copied verbatim (auto-scaling off), so the genuine CF
`scale_factor` / `add_offset` / `valid_min` / `valid_max` / `_FillValue`
attributes survive unchanged, and `sst` / `ice` keep the real chunked + deflate
+ **shuffle** storage, so the HDF5 value path decodes a real compressed field end
to end.

It complements the geostationary `goes16_abi_cmip.nc` with a different slice of
the stack: a **regular 1/4° lat/lon** analysis grid (vs the GOES fixed scan
grid), the deflate + **shuffle** filter chain (GOES used deflate alone), CF
unpacking driven by scalar `valid_min` / `valid_max` (GOES used the two-element
`valid_range`), and a 4-D `(time, zlev, lat, lon)` variable with singleton
`time` / `zlev`. Its 25 retained global attributes still exceed libhdf5's
8-attribute compact threshold, so the metadata spills into **dense** storage
(fractal heap `FRHP` + B-tree v2 `BTHD`) — the layout the #33 robustness work
hardened, exercised here on a real file.

The sibling `oisst_avhrr_v2.nc.oracle.json` records the regular-grid geolocation
(corner + 0.25° spacing) and, per packed field, the masking + scaling `netCDF4`
produces (auto mask+scale on): present / missing counts, value statistics, and
anchored per-index samples. `tests/oisst_real_world.rs` asserts the HDF5
backing, the dimension / variable resolution, the regular-grid coordinates, and
the chunked + deflate + shuffle value decode against it.

## fletcher32 checksum fixture (`hdf5_fletcher32.h5`)

A synthetic `h5py` (libhdf5) file written with `libver='latest'` carrying the
**fletcher32** checksum filter (id 3, target for #412). fletcher32 is not a
compressor: it appends a four-byte checksum to each stored chunk, which reading
verifies and strips.

The same 8×8 `float32` field (`arange(64) * 0.5`, 4×8 chunks) is written five
ways so the test compares them directly: `plain_deflate` (deflate alone, the
baseline), `f32_deflate`, `f32_only` (no compressor, so the stored chunk is the
element bytes verbatim plus four), `f32_shuffle_deflate`, and `f32_shuffle`
(shuffle + fletcher32, no compressor). A sixth dataset, `f32_odd`, is a 7-byte
`uint8` chunk that exercises the checksum's trailing-odd-byte branch, and is
also the only single-chunk dataset here (7 B raw, 11 B stored) — so it covers
the single-chunk index, whose chunk length comes from the layout message's
filtered size rather than from the chunk shape. The rest hold two chunks and go
through a fixed array.

`f32_shuffle` is the dataset that earns its place: it is the only one on which
a reader that returned the chunk unchanged is *visibly* wrong. The compressed
pipelines absorb the four extra bytes in the zlib decoder and decode correctly
anyway, whereas 132 bytes divides evenly by the 4-byte element and unshuffles
into 33 elements instead of 32, silently.

Built by `tools/build_hdf5_fixtures.py` (`build_fletcher32`, `track_times=False`
for reproducibility). The builder asserts that libhdf5 really did put filter 3
last in each pipeline and that `f32_only`'s stored chunk is exactly four bytes
longer than its raw chunk, so a libhdf5 that stopped applying the filter fails
the build rather than yielding a fixture that proves nothing. The checksum
vectors pinned in `hdf5/filter.rs` come from libhdf5 itself via the same file's
`fletcher32_oracle` helper. `tests/hdf5_fletcher32.rs` checks the decoded values
and the corruption reports. Part of #412.

## zstd filter fixture (`hdf5_zstd.h5`)

A synthetic `h5py` (libhdf5) file written with `libver='latest'` carrying the
**zstd** filter (id 32015, target for #413) — the compressor netcdf-c >= 4.9
recommends for new climate archives.

The same 8x8 `float32` field (`arange(64) * 0.5`, 4x8 chunks) is written five
ways: `plain_deflate` (the comparison baseline, no zstd), `zstd`,
`shuffle_zstd`, `zstd_fletcher32`, and `zstd_high` (level 19, a different frame
layout from the default).

`shuffle_zstd` is the dataset that earns its place. netcdf-c writes shuffle
then zstd, so reading has to undo zstd *first*; it is the one dataset here on
which a reader that ran the pipeline in write order is visibly wrong, and the
builder asserts its pipeline is exactly `[2, 32015]` so that ordering claim
cannot quietly stop being tested.

Unlike every other builder in `tools/build_hdf5_fixtures.py`, this one needs
**`hdf5plugin`** in addition to `h5py`: libhdf5 cannot write filter 32015
without the plugin it supplies. The builder fails the build rather than emit a
fixture with the filter silently absent. `tests/hdf5_zstd.rs` checks the decoded
values and the corrupt-frame report. Part of #413.

## szip filter fixtures (`hdf5_szip.h5`, `hdf5_szip_hand.h5`)

Synthetic files carrying the **szip** filter (id 4, #421), built by
`build_szip` and `build_szip_hand` in `tools/build_hdf5_fixtures.py` with
**h5py 3.16.0, libhdf5 2.0.0 and libaec 1.1.4**. The h5py wheel bundles libaec
as libsz, so libhdf5 writes szip with no plugin; the builder reads the libaec
version out of the bundled library and records it in each oracle's `source`.
Each `*.oracle.json` holds, per dataset, the h5py read-back of **every** value
(the test compares all of them), the pipeline and `cd_values` the file really
carries, and each chunk's filter mask, file offset and stored size. The
builders are deterministic: rebuilding gives the same bytes.

`hdf5_szip.h5` (`libver='latest'`) is written by libhdf5 itself. `cd_values`
are `(mask, pixels per block, bits per pixel, pixels per scanline)`, and the
builder refuses to write a dataset whose values are not the ones listed:

| Dataset | Type | `cd_values` | What it covers |
| --- | --- | --- | --- |
| `i2_ppb16` | `<i2` | 169, 16, 16, 32 | Two chunks; the size-prefix test alters the first |
| `i2_ppb10` | `<i2` | 169, 10, 16, 40 | Block 10, a size HDF5 allows outside CCSDS's 8/16/32/64 |
| `i4be_ppb32` | `>i4` | 177, 32, 32, 64 | MSB (mask bit 16, set for big-endian data); byte planes |
| `f4_ppb18` | `<f4` | 169, 18, 32, 36 | Block 18; 32-bit byte planes |
| `f8_ppb8` | `<f8` | 169, 8, 64, 16 | 64-bit byte planes, two chunks |
| `f8_ppb18` | `<f8` | 169, 18, 64, 20 | 64-bit, and 20 pixels per scanline padded to 36 |
| `u1_ppb8` | `\|u1` | 169, 8, 8, 32 | 8-bit pixels |
| `i4_precision16` | `<i4`, precision 16 | 169, 8, 16, 16 | Pixel (2 bytes) narrower than the element (4), decision D2 |
| `shuffle_szip` | `<i4` | 169, 16, 32, 32 | Pipeline `[shuffle, szip]` |
| `pps_not_multiple` | `<i2` | 141, 16, 16, 25 | 25 pixels per scanline padded to 32; the `EC` mask |
| `partial_scanline` | `<i2` | 169, 8, 16, 1024 | 3,000 pixels end part-way through the third 1,024-pixel scanline |
| `f4_pps_capped` | `<f4`, 1-D | 169, 32, 32, 4096 | One 5,000-pixel chunk: libhdf5 caps a scanline at 128 blocks, so the last scanline holds 904 pixels and libsz pads it to 4,096 |
| `f8_pps_capped` | `<f8`, 1-D | 169, 8, 64, 1024 | The same at 64 bits: 1,500 pixels, the last scanline 476 of 1,024 |
| `incompressible` | `\|u1` | 141, 8, 8, 8 | Random bytes: szip does not shrink them, so libhdf5 stores the chunk as it is with filter-mask bit 0 set |

`i4_precision16` holds only non-negative values. The reader does not apply a
fixed-point precision below the element width, so a negative value in a
16-bit-precision `int32` (stored `ec ff 00 00` for -20) would read as 65516.
That is a datatype gap, not an szip one (#795), and is kept out of this
fixture.

`hdf5_szip_hand.h5` (`libver='earliest'`) holds chunks libhdf5 reads but its
writer never produces. Each chunk is compressed by the wheel's own libsz
(`SZ_BufftoBuffCompress` through `ctypes`, the call `H5Zszip.c` makes), given
the 4-byte size prefix, and stored with `write_direct_chunk`. libhdf5's read-back
is the oracle, and the builder checks it equals the source array.

| Dataset | Type | `cd_values` | How it was made |
| --- | --- | --- | --- |
| `rsi1_i2` | `<i2` | 169, 16, 16, **5** | Written with pixels per scanline 40, then patched to 5 in the stored filter message: one block per scanline (RSI 1), 11 of its 16 pixels padding |
| `rsi1_f4` | `<f4` | 169, 32, 32, **1** | Patched from 64 to 1: one pixel per 32-pixel block, the case where libsz decodes into a copy 32 times the output |
| `deflate_szip` | `\|u1` | 169, 8, 8, 64 | Pipeline `[deflate, szip]`. libhdf5 skips szip on every chunk here, since szip never shrinks a deflate stream, so the chunks are `szip(zlib(data))` written with filter mask 0. The prefix is the deflate stream's length (61), not the chunk's (64) |

libhdf5's `set_local` never picks a scanline shorter than a block: it uses the
whole chunk instead. The patch is why this file is `libver='earliest'`:
version-1 object headers carry no checksum, so the edited filter message stays
valid. The builder asserts each patched sequence occurs exactly once.

**Where the reader is stricter than libhdf5.** libhdf5 checks the size prefix
only in a debug-build `assert` (`H5Zszip.c`), and libsz returns success with
short output when a stream runs out. Setting the prefix of `i2_ppb16`'s first
chunk to 256 MiB + 1 (`MAX_DECOMPRESSED_CHUNK` + 1) reads back correctly through
h5py 3.16, after allocating that much; the same on `deflate_szip` also reads
back. The reader refuses both, before allocating. When only shuffle precedes
szip the prefix must equal the chunk's length; behind a length-changing filter
it may be at most the chunk's length grown by that filter's worst case:
zlib's `deflateBound` for deflate (82 bytes for `deflate_szip`'s 64-byte
chunk), `ZSTD_COMPRESSBOUND` for zstd, 4 bytes for fletcher32, and the
longest stream szip's parameters allow, at most 33 times the chunk plus
4 KiB, behind an szip (#813, #975, `hdf5_szip_growth.h5`; #1016 replaced a
flat eighth plus 4 KiB with these).
A prefix of 511 or 513 on the 512-byte chunk fails in libhdf5 as well.
`a_chunk_whose_size_prefix_is_wrong_is_refused` and
`behind_deflate_the_prefix_is_bounded_by_the_chunk` in
`tests/hdf5_szip.rs` pin both; ADR-0012 decision 4 lists the divergence.

## szip growth fixture (`hdf5_szip_growth.h5`)

One `[szip, deflate]` chunk that libhdf5 reads, built by `build_szip_growth`
in `tools/build_hdf5_fixtures.py` with the same h5py, libhdf5 and libaec
(#813). `i2_growth` is a single 2,048-value `<i2` chunk (4,096 bytes) of
-1s (all bits set, the worst of a sweep of libsz over every 16-bit value),
`cd_values` 141, 32, 16, **1**: entropy coding without the NN
preprocessor, which would predict a constant chunk exactly, at 32 pixels per
block, with pixels per scanline patched from 2,048 to 1 the way
`hdf5_szip_hand.h5` patches its RSI-1 datasets (so `libver='earliest'`).
libsz pads each one-pixel scanline to a 32-pixel block, so the szip stream is
107,268 bytes, 26 times the chunk; deflate stores it in about a kilobyte, and
the chunk is written with `write_direct_chunk`. libhdf5's read-back is the
oracle, and the builder checks it equals the source and that the stream
still grows past the chunk plus an eighth plus 4 KiB, the bound before
#975.

The reader bounds deflate's output behind an szip by the longest stream
szip's parameters allow for the chunk, at most 33 times it, plus 4 KiB
(#975). At one pixel per scanline and 32 per block each 16-bit pixel is a
whole block of 4 + 512 bits, so that is 132,096 + 4,096 bytes here. Any
bound below 26 times the chunk refuses this chunk, which is what
`a_codec_behind_szip_decodes_a_stream_26_times_its_chunk` in
`tests/hdf5_szip.rs` pins.

## szip hostile fixture (`hdf5_szip_hostile.h5`)

Two szip chunks whose stated lengths are far past what their bytes hold
(#975), in a 41,695-byte file. Both datasets are `(4, 4)` with
`maxshape=(None, None)`, so a chunk may dwarf its dataset, and libhdf5 writes
the pipeline and the szip `cd_values` itself; each chunk is written with
`write_direct_chunk`.

- `szip_short_stream`: `float32` under `[shuffle, szip]`, `cd_values` 169,
  32, 32, 4096, in one chunk of `(8192, 8192)`, 64 Mi values and exactly
  256 MiB. The 20-byte chunk is the size prefix, stating 268,435,456 bytes,
  and 16 zero bytes of stream. libhdf5 reads it as zeros: libsz returns
  success on a stream that ends early, and libhdf5 checks the length only in
  a debug build (ADR-0012 decision 4). Fieldglass refuses it before
  allocating anything for it: 16 bytes of stream code at most 29,120.
- `szip_deflate_bomb`: `uint8` under `[szip, deflate]`, `cd_values` 141, 32,
  8, 2048, in one chunk of `(2048, 2048)`, 4 MiB. The 32,623-byte chunk is a
  zlib stream of 32 MiB of zeros. libhdf5 inflates all of it and then fails
  in szip ("filter returned failure during read"). Fieldglass stops deflate
  at 4,247,552 bytes, the longest stream szip's parameters allow for 4 MiB
  (4,243,456 bytes) plus 4 KiB for the size prefix and padding (#1016; it
  was the chunk plus an eighth plus 4 KiB, 4,722,688, before).

The oracle records the pipeline, the `cd_values`, where each stored chunk
lies, the bomb's inflated size and what libhdf5 makes of each read.
Self-generated by `tools/build_hdf5_szip_hostile_fixture.py` (run from the
repo root; needs `h5py` with its bundled libaec), with h5py 3.16.0 over
HDF5 2.0.0; the build is reproducible byte for byte. There is **no upstream
provenance or licensing constraint**. `tests/hdf5_szip_hostile.rs` reads it
under a tracking allocator, natively and under `wasm32-wasip1`.

## Codec bomb fixture (`hdf5_codec_bombs.h5`)

A deflate and a zstd chunk that each decompress to 32 MiB of zeros inside a
3 MiB chunk (#981), and a deflate and a zstd stream of 64 bytes, each in a
chunk stating 256 MiB (#986), in a 47,567-byte file. Every dataset is
`(4, 4)` with `maxshape=(None, None)`, so a chunk may dwarf its dataset, and
each chunk is written with `write_direct_chunk`.

- `deflate_bomb`: `uint8` under `[deflate]` in one chunk of `(1536, 2048)`.
  The 32,623-byte chunk is Python's `zlib.compress` of 32 MiB of zeros at
  level 9.
- `zstd_bomb`: `uint8` under `[zstd]` (filter 32015) in the same chunk. The
  1,043-byte chunk is the frame libhdf5 writes through `hdf5plugin`'s zstd
  filter at level 1 for one 32 MiB chunk of zeros, taken from an in-memory
  scratch file with `read_direct_chunk`. Its window is 512 KiB, which the
  oracle records.
- `deflate_short_stream`: `float32` under `[shuffle, deflate]` in one chunk
  of `(8192, 8192)`, exactly 256 MiB. The 12-byte chunk is `zlib.compress`
  of 64 zero bytes at level 9.
- `zstd_short_stream`: `float32` under `[shuffle, zstd]` in the same chunk.
  The 17-byte chunk is libhdf5's level-1 zstd frame of an `(8, 8)` `uint8`
  chunk of zeros, from a scratch file as above.

libhdf5 reads both bombs as zeros, with no error for the 29 MiB past the
chunk. Fieldglass refuses a stream that runs past its chunk's
length as a corrupt chunk (#813), stopping each codec at 3,145,728 bytes; this
fixture checks that the buffer it stops in is never reserved past that.
libhdf5 reads both short streams without error, returning mostly memory its
filters never wrote, which differs from run to run, so the oracle records
only that the read succeeded. Fieldglass refuses each as a chunk that decoded
to 64 bytes, not 268,435,456, and the fixture checks that it does so without
zeroing anything near the stated length. The oracle records the pipeline,
where each stored chunk lies, the streams' sizes, the zstd window and what
libhdf5 makes of each read.
Self-generated by `tools/build_hdf5_codec_bomb_fixture.py` (run from the repo
root; needs `h5py` and `hdf5plugin`), with h5py 3.16.0 over HDF5 2.0.0 and
hdf5plugin 7.0.0; the build is reproducible byte for byte. There is **no
upstream provenance or licensing constraint**. `tests/hdf5_codec_bombs.rs`
reads it under a tracking allocator, natively and under `wasm32-wasip1`.

## zstd wide-window fixture (`hdf5_zstd_wide_window.h5`)

One `uint8` dataset, `zstd_wide_window`, `(64, 64)` in one 4 KiB chunk under
`[zstd]` (filter 32015), whose stored chunk is a hand-built zstd frame stating
a 64 MiB window (#989). The 4,102-byte frame is the zstd magic, a frame header
descriptor of 0 (no content size, not single-segment, no dictionary, no
checksum), window descriptor `0x80` (`Window_Size` 2^26, RFC 8878 section
3.1.1.1.2), then 1,024 RLE blocks of 128 KiB of zeros, the last flagged: 128 MiB
in all, past the window, so a decoder must hold more than the window before it
can return a byte. It is written with `write_direct_chunk`. libhdf5's zstd
filter (`hdf5plugin`) fails the read ("filter returned failure during read").
Fieldglass refuses the frame from its header, as `ArrayError::WindowTooLarge`,
because a 4 KiB chunk's decoder keeps at most 8 MiB; before #989 it held about
192 MiB first. The oracle records the pipeline, where the chunk lies, the
frame's header and libhdf5's error. The Zarr fixtures carry the same frame in
`zstd_wide_window/`.
Self-generated by `tools/build_zstd_wide_window_fixtures.py` (run from the repo
root; needs `h5py` and `hdf5plugin`), with h5py 3.16.0 over HDF5 2.0.0 and
hdf5plugin 7.0.0; the build is reproducible byte for byte. There is **no
upstream provenance or licensing constraint**. `tests/hdf5_codec_bombs.rs`
reads it under a tracking allocator, natively and under `wasm32-wasip1`, and
`crates/fieldglass/tests/whole_variable_budget.rs` reads it through `Session`.

## szip long-stream fixture (`hdf5_szip_long_stream.h5`)

One chunk the reader must refuse, built by `build_szip_long_stream` in
`tools/build_hdf5_fixtures.py` with the same h5py, libhdf5 and libaec (#794).
`f8_long_stream` is a single 4x8 `<f8` chunk (256 bytes), `cd_values` 169, 8,
64, 8, szip alone, with the right size prefix, 256. Its stream is libsz's
encoding of 64 values, twice the chunk, stored with `write_direct_chunk`.

64-bit pixels are coded as byte planes laid out by the output's length, so
decoding 256 bytes of that stream puts bytes in the wrong places. libhdf5
reads the chunk without complaint and returns that: 60 of its 256 bytes differ
from the 32 values the chunk should hold. The oracle records libhdf5's
read-back as `values`, the intended values as `source_values`, and the count
as `wrong_bytes`; the builder fails if libhdf5 ever reads the chunk
correctly. Every length rule the reader applies passes here, so
`fieldglass_aec::sz::decompress` is what refuses it
(`AecError::TrailingInput`: a whole byte of stream left after the one the
output's length implies). `a_chunk_whose_stream_codes_more_pixels_is_refused`
in `tests/hdf5_szip.rs` pins it; ADR-0012 decision 4 lists the divergence.

## SZIP 2.x fixtures (`hdf5_szip2_h5repack.h5`, `hdf5_szip2_cross_le.h5`)

Two real files whose szip chunks were written by libhdf5 linked against the
HDF Group's own SZIP library, not libaec (#820). Every other szip
fixture here was written by libaec, and the byte-plane end-of-stream rule
(#794) was taken from libaec's encoder, so these check that rule against the
older encoder that wrote all szip data from before libaec.

Both are test inputs in the HDF5 source repository, committed here unchanged.
`tools/build_hdf5_szip2_fixtures.py` fetches them from
<https://github.com/HDFGroup/hdf5> at commit `348d507bdb77`, refuses a
download whose SHA-256 differs from the one it pins, and writes the oracle,
which also records the git blob id below:

| Fixture | Upstream path | Git blob | Bytes unchanged since |
| --- | --- | --- | --- |
| `hdf5_szip2_h5repack.h5` | `tools/test/testfiles/h5repack_szip.h5` | `b16d16907a81` | svn r12917, 2006-11-15 |
| `hdf5_szip2_cross_le.h5` | `test/testfiles/le_data.h5` | `e79ab47b416f` | svn r20855, 2011-05-17 |

**How we know SZIP 2.x wrote them.** The blob id of each file is the same at
the commit that last wrote it (`8f74e81758`, `89339ccce5`) and at today's
`develop`, so the bytes date from 2006 and 2011. libaec's code did not exist
yet: the first commit in its history (`3877ddd8ec`, "initial commit" on the
MathisRosenhauer/libaec GitHub mirror) is dated 2012-05-11, a year after the
later file, and its first release, 0.1.0, was announced on the netCDF mailing
list in 2013. In 2006 and 2011 the only szip encoder libhdf5 could link was
the HDF Group's SZIP, most likely 2.0 (February 2005) or 2.1 (November
2008); an older 1.x build cannot be ruled out for the 2006 file, but it is
the same library. Its release notes list no encoder change in 2.1 or in
2.1.1 (2017). The files carry no library version string
(HDF5 1.6 and 1.8 do not record one), so the date is the evidence.
Confidence: high. The encoder shows in the bytes too: re-encoding the 8
chunks that hold no padding with libaec 1.1.4 gives streams of the same
lengths, but different bytes in 6 of them, since the two encoders choose
different coding options for some blocks. The 4 edge chunks are not
comparable, since what a chunk holds past the dataset's edge depends on the
writer.

| Dataset | Type | `cd_values` | Chunks |
| --- | --- | --- | --- |
| `hdf5_szip2_h5repack.h5:dset_szip` | `<i4` [40, 20], `arange` | 169, 8, 32, 10 (NN) | 4 of [20, 10]; streams of 223, 227, 230 and 228 bytes |
| `hdf5_szip2_cross_le.h5:Szip_float_data_le` | `<f4` [7, 6] | 169, 4, 32, 12 (NN) | 4 of [4, 3], two of them edge chunks; streams of 44, 43, 35 and 34 bytes |
| `hdf5_szip2_cross_le.h5:Szip_float_data_be` | `>f4` [7, 6] | 177, 4, 32, 12 (NN, MSB bit set) | The same layout and stream lengths; different bytes (the byte planes are coded in the other order) |

At 32 bits szip codes 8-bit byte planes, so the MSB bit changes nothing in
the coding. `Szip_float_data_be` does not cover the MSB option, only a
big-endian element read through byte planes.

`le_data.h5` was written by HDF5's `test/gen_cross.c` for its cross-platform
read test, and also holds n-bit, scale-offset, deflate, shuffle and fletcher32
datasets. The reader does not decode the n-bit and scale-offset ones, and
the oracle lists only the szip datasets. The listing declines the n-bit
ones for their 20-bit float type, and names the 12 scale-offset ones as
undecodable for filter 6 (#1855, `tests/hdf5_unsupported_filter.rs`). Its sibling `be_data.h5`, written on
a big-endian host, holds the same szip chunks byte for byte, so it is not
committed.

**Result: the end-of-stream rule holds.** Every value of the three datasets
reads through the reader as h5py 3.16 (libhdf5 2.0.0) reads it
(`szip_written_by_the_hdf_group_szip_library_matches_h5py` in
`tests/hdf5_szip.rs`). Each of the 12 chunk streams, decoded by
`fieldglass_aec::sz::decompress` into the chunk's length, ends in its last
byte with some fill bits, and the same stream with one byte appended is
refused (`an_szip_2_stream_ends_where_the_byte_plane_rule_expects`). Stream
lengths such as 223 and 43 bytes show SZIP 2.x does not pad to a 16- or 32-bit
word. The SZIP 2.1.1 source agrees: `flush_encoded_bits` in `rice.c` writes
one byte for 1 to 8 pending bits and two for 9 to 16, and `fix_last_scanline`
fills a short last scanline to its full length before it is coded, as
libaec's `add_padding` does. These chunks all hold whole scanlines, so no
committed SZIP 2.x stream has a short last scanline; that case rests on the
source alone. All three datasets are 32-bit. No public SZIP 2.x file with
64-bit szip data was found.

Also checked, not committed: HDF5's `test/testfiles/noencoder.h5` (2008, one
stored `<i4` chunk) reads correctly too. `tools/test/testfiles/tfilters.h5` and
`h5stat_filters.h5` were rewritten in 2024, so their writer is unknown.

**License.** The HDF5 library and its test files are under the 3-clause BSD
license, with contributor, funding and UC LLNL statements that must be kept
in any redistribution. `LICENSE-HDF5.txt`, beside these fixtures, is HDF5's
whole `LICENSE` file at commit `348d507bdb77`. The builder checks its SHA-256
and writes it unchanged apart from one final newline, which upstream lacks
and the repository's hooks add:

- upstream: `b384492d25c6e4a49f371b646d9a81bc0a4b97cf0c66c2f3ed1b35f78a148732`
- committed: `7fc2014f4b819cf558dc9b14298b1ca21b2960f84ee2d2edc6267939d86eac1b`

## Anonymous-dimension fixture (`hdf5_phony_dims.h5`)

A synthetic `h5py` (libhdf5) file written with `libver='latest'` carrying **no
dimension scales at all**, so no dataset declares an axis and every one has to
be invented (#533).

Five datasets, shaped to rule out every rule simpler than netCDF-C's actual
per-axis reuse: `a_8x8` and `b_8x8` share a shape (the second must reuse the
first's pair); `a_8x8`'s two axes are both 8 long and still need two dimensions
(so length alone cannot deduplicate); `d_6x4` is `c_4x6` transposed (so whole
shapes cannot match either); and `e_1d7` is 1-D. Datasets are **created in an
order that differs from their alphabetical order**, because netCDF-C numbers
invented dimensions by name — a builder that agreed by accident would hide a
reader that numbered by discovery order instead.

The oracle is netCDF-C itself, read through netCDF4-python: `phony_dim_0..4` =
8, 8, 4, 6, 7, with `a_8x8`/`b_8x8` on `(0, 1)`, `c_4x6` on `(2, 3)`, `d_6x4` on
`(3, 2)` and `e_1d7` on `(4)`. `tests/hdf5_phony_dims.rs` pins all of it.
Built by `tools/build_hdf5_fixtures.py`. Part of #533.

## Taken phony-name fixtures (`netcdf4_phony_name_taken*.nc`)

Target for #2640: a dimension scale whose name is one netCDF-C gives an
anonymous axis, beside a dataset with no scales attached. Before #2640 the
reader handed that name out again, so one group listed two `phony_dim_0`
of different lengths and the dataset was read on the scale's length. The
first four files hold a scale of 7 values, `a` (7 values, 100 to 106)
attached to it, and `b`, 5 x 4 with the values 0 to 19 and no scales.
`_same_length.nc` holds a scale `phony_dim_0` of 5 values, `a` (5) on it,
and `c`, 5 x 4 x 3 with the values 0 to 59 and no scales:

| file | scale | `b` | netCDF-C 4.9.3 | this reader |
|---|---|---|---|---|
| `netcdf4_phony_name_taken.nc` | `/phony_dim_0` | `/b` | `/`: `phony_dim_0` 7, `phony_dim_1` 5, `phony_dim_2` 4; `b` on (`phony_dim_1`, `phony_dim_2`) | the same |
| `_in_child.nc` | `/phony_dim_0` | `/g/b` | `/`: `phony_dim_0` 7; `/g`: `phony_dim_1` 5, `phony_dim_2` 4; `b` on (`phony_dim_1`, `phony_dim_2`) | the same, `/g`'s as `/g/phony_dim_1` and `/g/phony_dim_2` |
| `_by_child.nc` | `/g/phony_dim_0` | `/b` | `/`: `phony_dim_1` 5, `phony_dim_2` 4; `/g`: `phony_dim_0` 7 | the same |
| `_ahead.nc` | `/phony_dim_1` | `/b` | `/`: `phony_dim_1` 7 (id 0), `phony_dim_1` 5 (id 1), `phony_dim_2` 4 (id 2); `b` on ids 1, 2. netCDF4-python does not open it (`AttributeError: 'NoneType' object has no attribute 'dimensions'`) | `phony_dim_1` 7, `phony_dim_2` 5, `phony_dim_3` 4 |
| `_same_length.nc` | `/phony_dim_0` (5) | `/c` | `phony_dim_0` 5, `phony_dim_1` 4, `phony_dim_2` 3; `c` on (`phony_dim_0`, `phony_dim_1`, `phony_dim_2`) | the same |

Each `<file>.oracle.json` holds what netCDF4-python 1.7.4 (libnetcdf
4.9.3, HDF5 1.14.6) reads back. Where netCDF4-python fails, it also holds
the root group as libnetcdf itself gives it, called through `ctypes`
(`libnetcdf_root`). netCDF-C names an anonymous axis
`phony_dim_<next dimension id>`, counting every dimension in the file,
lists it in the dataset's own group, and puts it on any dimension of the
group that already has its length, a real one included. Since #2752 this
reader does too; see the phony-group fixtures below. It lists every
dimension in the root, a nested one under its group's path. The one
divergence left is `_ahead.nc`: netCDF-C reserves no name, so it gives
`b`'s first axis the scale's own name, and one group has two dimensions
called `phony_dim_1`, of 7 and 5. This reader departs from netCDF-C there
on purpose: it never lists two dimensions with one name in a group, and
passes over `phony_dim_1`. Before #2752 `_in_child.nc` listed `b`'s axes
in the root, `_by_child.nc` numbered `b`'s axes from 0, `_same_length.nc`
put `c` on `phony_dim_1` to `phony_dim_3` and `_ahead.nc` gave `b`
`phony_dim_0` and `phony_dim_2`.

Self-generated by `tools/build_netcdf4_phony_name_taken_fixtures.py` (run
from the repo root; needs `h5py`, `netCDF4` and `numpy`), with h5py 3.16.0
over HDF5 2.0.0; the build is reproducible byte for byte. There is **no
upstream provenance or licensing constraint**.
`tests/phony_name_taken.rs` pins the table, and
`crates/fieldglass/tests/phony_name_taken.rs` what `Session` offers and
reads.

## Phony-group fixtures (`hdf5_phony_*.h5`, `netcdf4_phony_past_dimids.nc`)

Targets for #2752: how netCDF-C names the axes of a dataset with no
dimension scales attached when the file has groups, or has real dimensions
too. Read from netCDF-C 4.9.3's `libhdf5/hdf5open.c`: `rec_read_metadata`
reads every group, its own links first and then each child group, and
`read_scale` gives each dimension scale its `_Netcdf4Dimid`, or the next
dimension id when it has none (`nc4_dim_list_add` in
`libsrc4/nc4internal.c`). Once every group is read, `rec_match_dimscales`
visits each group's child groups and then its own variables, and
`create_phony_dims` puts each axis of a variable with no dimension scales
on the first dimension of its own group, in the order the group's
dimensions were made (its scales, then its anonymous axes), that has the
axis's length, is unlimited exactly when the axis is, and is not on the
variable already. Otherwise the axis gets a new dimension in that group,
`phony_dim_<next dimension id>`. A pure dimension's length is set when its
scale is read (`nc4_find_dim_len` over the variables read before it), and
netCDF-C writes the scale before any variable on it, so an unlimited one is
0 when axes are matched. A group's links are iterated by name unless it
tracks their creation order (`H5P_CRT_ORDER_TRACKED`, the Link Info
message's flag bit 0), as every group netCDF-C writes does; then they are
iterated in that order, which each link message states. A scale's length,
and whether it can grow, are its first axis's (`read_scale`), so a
coordinate variable `x(x, time)` is on a fixed `x` when only `time` grows.

| file | what it holds | netCDF-C 4.9.3 and this reader |
|---|---|---|
| `hdf5_phony_groups.h5` | no scales; `a` (3) in `/`, `b` (5) and `c` (3) in `/g`, `d` (3 x 4) in `/g/h` | `/g/h`: `phony_dim_0` 3, `phony_dim_1` 4; `/g`: `phony_dim_2` 5, `phony_dim_3` 3; `/`: `phony_dim_4` 3 |
| `hdf5_phony_beside_scales.h5` | scale `x` (4), `v` on it; `w` (4) and `z` (3 x 5) with no scales | `x` 4, `phony_dim_1` 3, `phony_dim_2` 5; `w` on `x`, `z` on (`phony_dim_1`, `phony_dim_2`) |
| `hdf5_phony_join_rules.h5` | `/`: unlimited coordinate `t` (3 written), `s` (unlimited, 3), `f` (3), `u` (unlimited, 4), `b` (4), pure unlimited dimension `p` (2 written), `e` (unlimited, 2), scale `x` (5, `_Netcdf4Dimid` 9). `/g`: scales `a` and `c` (4 each); `m` (4 x 4 x 4), `n` (5), `q` (4 x 4), `w` (4) | `/g`: `m` on (`a`, `c`, `phony_dim_12`), `n` on `phony_dim_13` 5, `q` on (`a`, `c`), `w` on `a`. `/`: `s` on `t`, `b` on `phony_dim_14` 4, `e` on `phony_dim_15` 2 (unlimited), not on `p`, which netCDF-C reads as 0 long, `f` on `phony_dim_16` 3, `u` on `phony_dim_17` 4 (unlimited) |
| `netcdf4_phony_creation_order.nc` | written by netCDF-C: `y` (2) made before `x` (2), `v` on (`y`, `x`), groups `z` then `a`; then by h5py `sf` (2 x 2), `q` (5) then `p` (6), and `k` (7) in `/z` and `/a` | `sf` on (`y`, `x`), not (`x`, `y`) as name order gives; `/z/k` on `phony_dim_2`, `/a/k` on `phony_dim_3`; `q` on `phony_dim_4`, `p` on `phony_dim_5` |
| `netcdf4_phony_scale_first_axis.nc` | written by netCDF-C: `x` (4), unlimited `time`, coordinate variable `x` on (`x`, `time`) with 2 records; then `w` (4) by h5py | `x` fixed, `w` on `x` |
| `hdf5_phony_unordered_links.h5` | by h5py, a root that tracks creation order: scale `x` (2), then `v` (2); `v`'s link message then patched to state no creation order (flag bit 2 cleared, the 8-byte field taken out, 8 zero bytes at the end to keep its size, checksum remade) | `v` on `x` (the known divergence below) |
| `netcdf4_phony_past_dimids.nc` | written by netCDF-C: `x` (4), `y` (3), unlimited `t` (`tv`, 3 records), `v` (`y`, `x`); then `q` (4), `r` (5) and `s` (unlimited, 3) with no scales, added by h5py | `q` on `x`, `r` on `phony_dim_3` 5, `s` on `phony_dim_4` 3 (unlimited), not on `t` |

This reader lists every dimension in the root, a nested group's under the
group's path (`/g/h/phony_dim_0`), as it lists the group's scales. Each
`<file>.oracle.json` holds what netCDF4-python 1.7.4 (libnetcdf 4.9.3,
HDF5 1.14.6) reads back: each group's dimensions, their lengths and whether
they are unlimited, and each variable's dimensions.
`tests/hdf5_phony_groups.rs` compares every dimension and every variable's
axes with it.

Known divergences, none in these files:
- A group that tracks the creation order of its links, one of which
  states none, is not one libhdf5 writes: the Link Info message says the
  order is tracked (IV.A.3.c, flag bit 0), and a Link message without the
  field says it is "not stored for links in this group" (IV.A.3.g, flag
  bit 2). libhdf5 reads the missing order as 0, which another link may
  have too, so the order netCDF-C visits the group in is not defined. This
  reader visits it by name, puts no axis of it on a dimension scale, which
  the order would choose, and reports the group as repaired under
  `hdf5.link.creation-order`. `hdf5_phony_unordered_links.h5` is the case:
  netCDF-C puts `v` on `x`, and this reader puts it on `phony_dim_1`.
- A dataset this reader leaves out, such as one of a float layout it does
  not decode (`f32_prec24` in `hdf5_fixed_point_precision.h5`), or one
  reached by a soft link (`hdf5_btree_k_sb1.h5`), takes no anonymous axes,
  where netCDF-C reads it and numbers its axes. The variables after it are
  numbered from a lower number.
- A dataset whose `DIMENSION_LIST` is damaged is put on anonymous axes of
  its own group, numbered after every other, and joins no real dimension
  (#1695). netCDF-C reads such a list, or fails.
- In `hdf5_sizes_o8_l4.h5` (4-byte lengths), libhdf5 reads `time`'s maximum
  of `0xFFFFFFFF` as a fixed size, so netCDF-C puts the 3-long axes of
  `contig` and `many_attrs` on it. This reader reads a maximum of all
  bits set in a field of any length size as `H5S_UNLIMITED`, as it did
  before #2752, so `time` is unlimited and those axes are not put on it.
  Which of the two is right for a 4-byte length is not settled here.

Self-generated by `tools/build_hdf5_phony_groups_fixtures.py` (run from the
repo root; needs `h5py`, `netCDF4` and `numpy`), with h5py 3.16.0 over HDF5
2.0.0 and netCDF4-python 1.7.4 (libnetcdf 4.9.3); the build is reproducible
byte for byte. There is **no upstream provenance or licensing constraint**.

## Fixed-point precision fixture (`hdf5_fixed_point_precision.h5`)

A synthetic file written by h5py 3.16.0 (libhdf5 2.0.0) with `libver='latest'`,
holding integers that do not fill their container (#795). The HDF5 file format
specification (version 3, IV.A.2.d, "Fixed-Point Bit Field Description" and
"Fixed-Point Property Description") gives a fixed-point type a bit offset and a
bit precision: the value is the `precision` bits starting `offset` bits above
the least significant bit, the bits below and above are padding (zeros or ones
per the lo_pad / hi_pad flags), and a signed value's sign bit is the top bit of
the precision. libhdf5 agrees with the spec here, so h5py's read-back is the
value oracle.

h5py's high-level API cannot ask for such a type, so `build_fixed_point_precision`
builds each one through `h5py.h5t` (copy a standard type, then `set_precision`,
`set_offset`, `set_pad`) and writes native values through `h5d`, letting
libhdf5 pack them. The datasets cover signed and unsigned, little- and
big-endian, 1-, 2-, 4- and 8-byte containers, offsets 0 to 8, negative values
down to each precision's minimum, padding written as ones, a chunked dataset
whose unwritten chunks read as a packed Fill Value message default (-7), and a
dataset masked by a `_FillValue` attribute of the packed type. Two root
attributes carry packed values too. The oracle records each type's offset,
precision, padding and sign, the values h5py reads back, and the stored bytes
of every contiguous dataset, so the packing is visible in the fixture itself.

`f32_prec24` is a 24-bit float in a 32-bit container (sign at bit 23, 7-bit
exponent at bit 16, 16-bit mantissa, bias 63). h5py reads it back as
[1.5, -2.25, 0.0]. The reader decodes only the IEEE binary32 / binary64
layouts and reports this one as unsupported rather than reading its container
as an IEEE `f32`.

The build is reproducible (`track_times` off). `tests/hdf5_fixed_point_precision.rs`
checks every dataset and attribute against the oracle. Part of #795.

## `hdf5_float16.h5` (half precision, #2064)

Built by `tools/build_hdf5_fixtures.py --float16` (`build_float16`) with h5py
3.16.0 (libhdf5 2.0.0) and NumPy 2.4.6, `libver='latest'`. Synthetic; no
third-party data. Four NumPy `float16` datasets, which libhdf5 stores as a
two-byte floating-point datatype with the IEEE 754 binary16 layout (sign at
bit 15, 5-bit exponent at bit 10, 10-bit mantissa, bias 15):

| Dataset | Byte order | Layout | Fill |
|---|---|---|---|
| `half_le_contiguous` | little | contiguous, 8 x 16 | `_FillValue` attribute -10000 |
| `half_be_contiguous` | big | contiguous, 8 x 16 | none |
| `half_chunked_fill` | little | 2 x 4 chunks, gzip + shuffle, 3 of 6 written | Fill Value message and `_FillValue` -9999, stored as -10000 |
| `half_be_chunked` | big | 2 x 3 chunks, 1 of 4 written | Fill Value message 0.5, no attribute |

The two contiguous datasets hold every kind of half (signed zeros,
subnormals, the smallest normal, the largest finite half, infinities, quiet
and signaling NaNs with payloads) followed by every 631st bit pattern. The
root group carries `half_attr`, an `f2` attribute of four values.

`hdf5_float16.h5.oracle.json` records what h5py reads back, each element as
its 16 bits, plus the layout fields libhdf5 reports, the stored chunk counts
and the fill values. libhdf5 agrees with IEEE 754 for this layout, so it is
the value oracle. The builder refuses to write the oracle if libhdf5 changes
a half's bits or stores another layout. The build is reproducible (same
sha256 on a rerun). `tests/hdf5_float16.rs` checks every element against a
value worked out from the IEEE 754 definition. NetCDF defines no `nc_type`
for a half, so the reader names it `float16` (`NcType::Float16`), as the
GeoTIFF reader names a GDAL `Float16` band, and reads each element as the
value it holds. netCDF-C 4.9.3 (through netCDF4-python) opens such a file,
but gives the dataset a type it does not recognize, and leaves an `f2`
attribute out without a word.

## Curvilinear corpus (`rtofs_tripolar_arctic.nc`, `rtofs_tripolar_fold.nc`, `mirs_swath_n21.nc`)

The two-dimensional-coordinate corpus for #444, built by
`tools/build_netcdf_curvilinear_fixtures.py`. Both are windows of immutable
objects in public AWS Open Data buckets that need no credentials, so the
builder reproduces the same bytes on any future run — neither source is a
rolling operational file. Both are works of the U.S. Government (NOAA/NCEP and
NOAA/NESDIS) and are **not subject to copyright protection** in the United
States (17 U.S.C. § 105); NOAA distributes them without restriction.

The pair exists because "curvilinear" covers two different shapes of
irregularity, and an implementation can handle one and fail the other.

### `rtofs_tripolar_arctic.nc` — ocean tripolar

- Source: <https://noaa-nws-rtofs-pds.s3.amazonaws.com/rtofs.20240201/rtofs_glo_2ds_n000_ice.nc>
- Product: NCEP Global Real-Time Ocean Forecast System (RTOFS), global HYCOM,
  2-D surface ice fields, 2024-02-01 nowcast (`n000`).
- Subset: `[Y 3098:3298, X 1024:1284]` of the 3298 x 4500 source, plus
  `Latitude`, `Longitude`, `MT`, `Date` and three ice fields; deflate level 9.

South of about 47 °N the RTOFS mesh is an ordinary Mercator lat/lon. North of it
the grid is replaced by a **bipolar** patch whose two poles are placed over land
so that neither sits in the ocean, which is what lets the model run to the pole
without a singularity in water. The consequence for a reader is that a single
row of the array runs from 47 °N up over a pole and back down: the last row of
the *full* grid reaches 90 °N twice, at columns 1124 and ~3374.

The committed window is centered on the first of those. Every row in it varies in
latitude — 1.7° at the bottom edge rising to 5.0° at the row over the pole —
where a row of the regular mesh is flat to float precision. Its longitudes are
kept as the source writes them, **unnormalized**, spanning 74° to 1019°.

### `rtofs_tripolar_fold.nc` — the fold itself

- Source: the same RTOFS file as `rtofs_tripolar_arctic.nc`, above, under the
  same license note.
- Subset: the last 28 rows, `[Y 3270:3298]`, at full width (4500 columns), plus
  `Latitude`, `Longitude`, `MT`, `Date` and `ice_coverage`; deflate level 9.
- Built by `python3 tools/build_netcdf_curvilinear_fixtures.py rtofs_fold`.

The grid folds along its last row, which lies on the meridians 106 °W and 74 °E
from 47 °N up to the pole: the last row is the row below it in reverse, so
column `i` of one meets column `ni - 1 - i` of the other on the ground. The
Arctic window above holds only one side of that, so it cannot show a line
crossing the fold. This one holds both, and is deep enough that every segment
of the 1:110m coastline that crosses the fold has both ends in it. The builder
asserts the fold is there. `crates/fieldglass/tests/tripolar_fold_overlay.rs`
uses it to check that overlays on the source view are not joined across the
fold (#1430).

### `mirs_swath_n21.nc` — satellite swath

- Source: <https://noaa-nesdis-n21-pds.s3.amazonaws.com/NPR_MIRS_IMG_33min/2023/09/19/NPR-MIRS-IMG_33min_v11_n21_s202309191449310_e202309191523380_c202309191705326.nc>
- Product: NOAA-21 (JPSS-2) Microwave Integrated Retrieval System (MiRS)
  imagery, 33-minute granule, 2023-09-19.
- Subset: scanlines `[660:760]` of 768, all 96 fields of view, plus `Latitude`,
  `Longitude` and four retrieved fields; deflate level 9.

A cross-track microwave sounder geolocates every field of view individually, so
the swath is curvilinear by construction rather than by a polar patch. The
committed scanlines are the end of the descending pass, chosen because they
cross the antimeridian *and* converge on the south pole (reaching 85 °S) — the
two cases a naive reader gets wrong in opposite directions, one by unwrapping
longitude and one by assuming a row is a parallel. A benign mid-latitude window
of the same granule would satisfy every structural assertion and catch neither.

The retrieved fields are stored as `int16` with CF `scale_factor` and
`_FillValue` (`RR` carries no `_FillValue`, which is why the builder cannot
assume one), so the fixture exercises the unpacking seam alongside the geometry.

`tests/curvilinear_corpus.rs` reads both, and pins today's behavior: the 2-D
coordinates are classifiable on their own attributes but never reach axis
detection, because that is offered only 1-D coordinate variables. #445 is what
changes it.

## `../fuzz_seeds/oom_large_fill_dataset.h5`

A byte-for-byte copy of the seed of the same name in this crate's fuzz corpus
(`fuzz/corpus/parse/`), read by `tests/whole_variable_budget.rs` (#847). It is
the 13 KB input on which the project's time-boxed CI fuzz run reported
out-of-memory: libFuzzer's mutation of a seed corpus drawn from this crate's
own test fixtures, whose second dataset declares a chunked 9,175,044 × 16 shape
of four-byte elements and stores no chunks. The fuzz directory is a separate
package, so `cargo package` leaves it out; the copy is what the published
crate's test reads (#926). It sits in `tests/fuzz_seeds/`, outside this
directory, so neither the `*.nc` and `*.h5` sweeps nor the napi display
golden's corpus walk treat a hostile seed as a fixture.

As the fuzzer wrote it, that dataset's dataspace states a maximum extent of
4 under a current extent of 9,175,044, which the format rules out (#2399):
h5py refuses it, and Fieldglass leaves it out as damaged. Both
`whole_variable_budget.rs` tests (this crate's and the `fieldglass` crate's)
therefore raise the first maximum extent, the 8 bytes at 6216, to 9,175,044
before they open it. h5py opens the result as a 9,175,044 x 16 `float32`
dataset in 4 x 16 chunks, none stored. The fuzz corpus carries that patched
file too, as `fuzz/corpus/parse/large_fill_dataset_valid_extent.h5`, so the
fuzzer still reaches the budget path; the original stays beside it, and
`packaged_fixture_copies.rs` keeps it identical to this copy.

## Classic record-layout fixtures (`record_single_*.nc`, `record_mixed_cdf1.nc`)

Targets for the record stride of NetCDF classic (#204). The format
specification makes `recsize` the sum of the record variables' `vsize`, each
padded to 4 bytes, except that "when there is only one record variable and it
is of type character, byte, or short, no padding is used between record
slabs". It adds that `vsize` still includes the padding in that case, so
"readers should ignore vsize and assume no padding". The reader used to step by
`vsize`, and so failed on every file of that shape.

Self-generated by `tools/build_netcdf_record_layout_fixtures.py` (run from the
repo root; needs `netCDF4` + `numpy`), with netCDF4 1.7.4 over libnetcdf 4.9.3,
so there is **no upstream provenance or licensing constraint**. Each file has 3
records.

- `record_single_short_cdf1.nc`, `record_single_short_cdf2.nc`,
  `record_single_short_cdf5.nc`: one `short` record variable `s(time, x=3)`.
  `vsize` is 8 on disk and the records are 6 bytes apart, the last ending at
  the end of the file. One per version, because `vsize` and `begin` change
  width between them.
- `record_single_ubyte_cdf5.nc`: the same with a CDF-5 `ubyte`. The
  specification's sentence names `char`, `byte` and `short` only, the types
  narrower than 4 bytes when it was written, and says nothing of CDF-5's
  `ubyte` and `ushort`. libnetcdf packs them the same way, as this file shows,
  and the reader follows it. For every other type the question does not arise:
  a slab of 4- or 8-byte elements needs no padding.
- `record_mixed_cdf1.nc`: three record variables, `label` (`char`), `a`
  (`byte`) and `b` (`short`), plus a fixed `float` variable `f`. Every record
  slab is padded, so `recsize` is 12, and the `char` variable, which value
  decode rejects, still takes its place in each record.

The shared `record_layout.oracle.json` records the values `netCDF4` reads for
every numeric variable. `tests/classic_record_layout.rs` checks the decoded
values against it and the planned offsets against the specification.

## Classic `numrecs` fixtures (`numrecs_huge_cdf1.nc`, `numrecs_huge_cdf5.nc`, `numrecs_streaming_cdf1.nc`, `numrecs_streaming_cdf5.nc`, `numrecs_streaming_partial_cdf1.nc`, `numrecs_streaming_partial_cdf5.nc`)

Targets for a record count the file does not back (#1000). A classic header
states `numrecs` before any record, and the reader used to plan one byte range
per stated record before checking the ranges against the file's size.

Each file starts as the same small file, written by libnetcdf: an unlimited
`time`, `x = 1`, a `double` coordinate `time(time)`, a `byte` variable
`v(time, x)` and a fixed `float` variable `f(x)`, with 2 records written
(`time` 0 and 6, `v` 7 and -8, `f` 0.5). `recsize` is 12. Only the `numrecs`
field after the magic is then changed:

- `numrecs_huge_*.nc` state 60,000,000 records. At that count `time` and `v`
  are inside the whole-variable budget and a read of every record is inside the
  64 Mi-value field cap, so nothing refuses them before their ranges are
  planned: 960 MB of ranges for a whole read, about 1.5 GB for a region.
  CDF-1 states the count in 32 bits, CDF-5 in 64.
- `numrecs_streaming_*.nc` state the specification's STREAMING value, every
  bit set, which the format grammar defines as an indeterminate record count.
  libnetcdf writes no such file, so it is made the same way.
- `numrecs_streaming_partial_*.nc` are the streaming files with their last 5
  bytes cut off, as a write interrupted part way through record 1 leaves them
  (#1008). Record 1 has 7 of its 12 bytes, so the file holds 1 whole record.

**Known divergence.** libnetcdf 4.9.3 opens the huge files with `time` of
length 60,000,000 and reads any record past the 2 in the file as 0, without
an error. It reads CDF-1 STREAMING as a count of 4,294,967,295 records, not
as STREAMING, and crashes (SIGSEGV) opening the CDF-5 one. Fieldglass refuses a read of a record past the end of the file,
since the specification puts every record's data in the file.

For STREAMING, the specification's note on `numrecs` says the count "must be
determined by other means, such as reading them or computing the current
number of records from the file length and other information in the header".
Fieldglass computes it (#1008): the bytes from the lowest `begin` of the record
variables to the end of the file, over `recsize`, rounded down, so 2 records
for `numrecs_streaming_*.nc` and 1 for `numrecs_streaming_partial_*.nc`. A
partial last record is not counted or read. netCDF-Java does the same:
`ucar.nc2.iosp.netcdf3.N3header` sets `numrecs = (actualSize - recStart) /
recsize` when the header states -1, with `recStart` the lowest record `begin`
(checked at Unidata/netcdf-java commit `21f739a`). It sums the header's
`vsize` for `recsize`, where Fieldglass computes it from the shapes as the
specification says (#204); the two agree on these files. A writer that leaves
off the last record's trailing padding loses that record from the count, in
Fieldglass as in netCDF-Java.

Self-generated by `tools/build_netcdf_numrecs_fixtures.py` (run from the repo
root; needs `netCDF4` + `numpy`), with netCDF4 1.7.4 over libnetcdf 4.9.3; the
build is reproducible byte for byte. There is **no upstream provenance or
licensing constraint**. `tests/classic_numrecs.rs` reads them through the
reader and the umbrella's `tests/numrecs_past_the_file.rs` through `Session`,
each measuring what a refused read holds.

## Large sparse fixture (`netcdf4_large_sparse.nc`)

Target for region reads (#939): a variable too large to decode whole, of which
a viewer must still draw one plane. `t2m(time = 120, lat = 721, lon = 1440)` is
float32, 124,588,800 values, about 2.5 GB decoded whole, chunked one time step
per chunk and deflated. Only time steps 7 and 119 are written, each row holding
its latitude rounded to a whole degree (step 119 adds 100), so the file is
40 KB; every other chunk is never allocated and reads as the `_FillValue`,
-999. The `time`, `lat` and `lon` coordinates are written in full.

Self-generated by `tools/build_netcdf_large_sparse_fixture.py` (run from the
repo root; needs `netCDF4` + `numpy`), with netCDF4 1.7.4 over libnetcdf 4.9.3
and HDF5 1.14.6, so there is **no upstream provenance or licensing
constraint**. `tests/region_reads.rs` checks plane, raw and time-series reads
against the values the script writes; the umbrella's
`tests/large_variable_plane.rs` draws a plane through `Session` and bounds the
memory it holds while doing so.

## Fill-only field-cap fixtures (`fill_only_past_field_cap.nc`, `fill_only_at_field_cap.nc`)

Targets for the one-field cap on a region read (#942). Each holds one chunked,
deflated float32 variable `t(y, x)` that stores no chunk, so every value reads
as the `_FillValue`, 1.5, and the file is 8 KB whatever its shape.
`fill_only_past_field_cap.nc` is 10000 × 10000: inside the 2 GiB
whole-variable budget, and its one plane is past `MAX_FIELD_POINTS` (64 Mi
values), so drawing it is refused. `fill_only_at_field_cap.nc` is 8192 × 8192,
exactly `MAX_FIELD_POINTS`, the largest plane a read may hold, and draws.

Self-generated by `tools/build_netcdf_fill_only_field_fixtures.py` (run from
the repo root; needs `netCDF4` + `numpy`), with netCDF4 1.7.4 over libnetcdf
4.9.3 and HDF5 1.14.6, so there is **no upstream provenance or licensing
constraint**. The umbrella's `tests/whole_variable_budget.rs` reads both
through `Session`, natively and under `wasm32-wasip1`.

## Hostile Fixed Array fixture (`hdf5_fixed_array_huge_count.h5`)

A Fixed Array chunk index whose entry count would size an allocation of
hundreds of gigabytes (#939 review). h5py (libver `latest`) writes a 5 × 7
float32 dataset `v` with 1 × 1 chunks; the dataspace is then patched to
131072 × 131072, and the `FAHD` header to `page_bits` 63 and 2^34 entries, which
equals the patched chunk grid. The object header's and the `FAHD`'s lookup3
checksums are recomputed, so nothing but the counts is wrong. The reader
refuses the chunk grid past `MAX_BTREE_NODES` chunks before it sizes anything
from it.

Self-generated by `tools/build_hdf5_fixed_array_count_fixture.py` (run from the
repo root; needs `h5py` + `numpy`), with h5py over HDF5 2.0.0, so there is
**no upstream provenance or licensing constraint**.
`tests/region_reads.rs::a_fixed_array_counting_more_chunks_than_an_index_may_hold_is_refused`
and the umbrella's `a_line_through_a_hostile_fixed_array_is_refused_not_allocated`
read it, the latter also under `wasm32-wasip1`.

## Chunk-ceiling fixture (`hdf5_chunk_past_ceiling.h5`)

Compressed chunks that decode past what the reader decodes at once (#970). A
chunk may be far larger than its dataset when the dataset is extendable, so
the 55,412-byte file holds four `(4, 4)` datasets with `maxshape=(None, None)`
under version-1 chunk B-trees:

- `zstd_f4_past_field_cap`: `float32` in one zstd chunk of `(16384, 16384)`,
  256 Mi values and 1 GiB decoded, past the field cap.
- `zstd_f8_past_ceiling`: `float64` in one zstd chunk of `(5120, 8192)`,
  40 Mi values, inside the field cap, and 320 MiB decoded, past the 256 MiB
  one chunk may decode to.
- `deflate_f8_bomb`: the same chunk shape under gzip, holding a 17-byte zlib
  stream of 1 KiB.
- `deflate_f8_unwritten`: the same with no chunk stored.

The zstd chunks are valid: each is a frame of RLE blocks repeating `0x41`,
with the content size in its header, written with `write_direct_chunk`. libhdf5
reads both back, every value 12.078431129455566 (`float32`) or
2261634.5098039214 (`float64`), and the oracle records those reads and where
each stored chunk lies. libhdf5 does not check how long a chunk inflates to,
so it reads the bomb's chunk past the 1 KiB it inflated, into memory it does
not own: the values vary run to run and the read sometimes crashes (SIGSEGV).
The oracle says so rather than recording one run. Fieldglass refuses each
stored chunk before reading it, as too large rather than corrupt, and reads
the unwritten dataset as its fill value, 0, as libhdf5 does.

Self-generated by `tools/build_hdf5_chunk_ceiling_fixture.py` (run from the
repo root; needs `h5py` and `hdf5plugin`), with h5py 3.16.0 over HDF5 2.0.0
and hdf5plugin 7.0.0; the build is reproducible byte for byte. There is **no
upstream provenance or licensing constraint**. `tests/hdf5_chunk_ceiling.rs`
and the umbrella's `a_variable_in_chunks_too_large_to_decode_is_unsupported`
read it, the latter also under `wasm32-wasip1`. The umbrella's
`tests/kerchunk_chunk_ceiling.rs` reads it through kerchunk's reference to
it, built by `tools/build_kerchunk_chunk_ceiling_fixture.py` (#2804).

## Non-finite coordinate fixture (`non_finite_coordinates.nc`)

Target for #1172: 1-D coordinates holding NaN or infinity, which CF (§1.3,
after the NUG) does not allow in a coordinate variable. Five `float32` 3 × 4
fields: `all_nan` on a latitude that is NaN throughout, `hole` on a latitude
with NaN between finite ends, `infinite_end` on a longitude ending in
+infinity, `placed`, the same field on finite coordinates, as the control, and
`masked` on a latitude whose `_FillValue` (-999) sits in the middle. Only that
latitude carries a `_FillValue`, so every NaN is read as written rather than
masked.

Self-generated by `tools/build_netcdf_non_finite_coordinate_fixture.py` (run
from the repo root; needs `netCDF4` + `numpy`), with netCDF4 1.7.4 over
libnetcdf 4.9.3, as NetCDF-3 classic; the build is reproducible byte for byte.
There is **no upstream provenance or licensing constraint**. The umbrella's
`tests/non_finite_coordinates.rs` and the conformance suite's
`non_finite_coordinates/*` cases assert that every field but `placed` is
refused naming the coordinate and that `placed` is placed.

## Variable-length string attribute fixtures (`netcdf4_string_attributes.nc`, `h5py_string_attributes.h5`)

Target for #1549: attributes of type `NC_STRING`, which HDF5 stores as a
variable-length string (datatype class 9, type 1). Each element of such an
attribute is a global-heap ID (length, collection address, object index), and
the text lives in a global-heap collection. They used to be dropped, so a
`calendar = "noleap"` stored this way read as absent (the #1033 case).

`netcdf4_string_attributes.nc` is written with netCDF4-python, the netCDF-C
layout: `NC_STRING` global and variable attributes as one-element arrays beside
`NC_CHAR` ones (`history`, `time:units`), `time:calendar = "noleap"` under a
small `temperature(time, lat, lon)` map a host can draw, an empty
string, non-ASCII UTF-8 text, string arrays of two and three elements (one
holding a comma and one a double quote), and a `dense` variable with twelve
attributes, past the eight netCDF-C keeps in the object header, so they sit in
dense storage (fractal heap and B-tree). `h5py_string_attributes.h5` is
written with h5py, the h5netcdf / h5py layout: a scalar variable-length string
for every `str` attribute, a one-element array, a variable-length and a
fixed-length string array, and a variable-length array whose strings hold a
newline and a tab.

Self-generated by `tools/build_netcdf4_string_attribute_fixtures.py` (run from
the repo root; needs `netCDF4` and `h5py`), with netCDF4 1.7.4 over libnetcdf
4.9.3 and HDF5 1.14.6, and h5py 3.16.0 over HDF5 2.0.0; the build is reproducible byte for
byte. There is **no upstream provenance or licensing constraint**. The sibling
`netcdf4_string_attributes.oracle.json` is every attribute of both files as
netCDF4-python reads it back: a string, or a list of strings for an array.
`tests/hdf5_string_attributes.rs` holds the reader to it. A list of strings
has no variant in the attribute model, so it is pinned as the elements
`ncdump` prints for it: each quoted and escaped as netCDF-C's `pr_att_string`
writes it (a control character as `\n`, `\t` or octal), joined by `", "`, with
no brackets.

**Known divergence from libhdf5** (#1557). The specification's Global Heap
section says "Each object has a unique identification number within a
collection", so a heap ID names one object. When two objects carry the index a
lookup asks for, within the part of the run read, the reader refuses that
lookup; a run cut short at a malformed object or the object budget is not read
past, so a repeat beyond the stop goes unseen. An index repeated elsewhere in
the collection does not affect other lookups. libhdf5 2.0.0 (h5py 3.16.0) reads
a repeated index as the last object that carries it, with no error. The cases
are patched into these fixtures and `hdf5_no_userblock_earliest.h5` inside the
tests, not committed as files:

- `tests/hdf5_string_attributes.rs`: a repeated string index in
  `h5py_string_attributes.h5` leaves out the attributes that name it, where
  libhdf5 reads `vlen_list` as `["K", "yz"]`; one in
  `netcdf4_string_attributes.nc` leaves the dimensions, held in the same
  collection, resolving.
- `tests/hdf5_dimension_scales.rs`: a repeated `DIMENSION_LIST` index in
  `hdf5_no_userblock_earliest.h5` leaves `v` on anonymous `phony_dim_N`
  axes, with a note that its `DIMENSION_LIST` is damaged (#1695), where
  libhdf5 reads `v`'s dimensions as `(x, x)`. From #1557 until #1695 it
  refused the file's metadata.

A heap ID's length that differs from its object's size is refused, as libhdf5
refuses it ("Expected global heap object size does not match"), so that case
agrees. libhdf5 had not returned after 60 s on the `DIMENSION_LIST` file whose
last object is grown over the free-space object's header.

## Damaged string attribute fixture (`netcdf4_damaged_text.nc`)

Target for #1604: a file the reader keeps with attributes it could not read,
so a host's tests can show the note that names them. It is
`netcdf4_string_attributes.nc` with two global-heap IDs patched: the length in
the ID of `temperature`'s `long_name` and in that of the global `title` is one
more than the object's size. The reader refuses each lookup, as libhdf5 does
(see the divergence note above, which agrees on this case), so `temperature`
is kept without its `long_name` (#1569) and the file opens without its
`title`.

Self-generated by `strings_damaged` in
`crates/fieldglass/tests/string_attribute_budget.rs`. Rebuild with
`FIELDGLASS_UPDATE_FIXTURE=1 cargo test -p fieldglass --test
string_attribute_budget the_damaged_text_fixture`; the same test without the
variable checks the committed bytes are what it builds. No upstream provenance
or licensing constraint.

## String-list CF attribute fixture (`netcdf4_string_lists.nc`)

Target for #1570, written with netCDF4-python, the netCDF-C layout. It holds
`NC_STRING` attributes (`setncattr_string`) beside `NC_CHAR` and numeric ones,
and four CF attributes CF reads as one string, stored as a list:
`time:calendar = ["noleap", "360_day"]`, `step:units` of two time units,
`pr:units = ["kg m-2 s-1", "mm day-1"]`, and `tas:units = ["K"]`, a
one-element list (a 1-D dataspace of one element). `tas(time, lat, lon)` and
`pr(step, lat, lon)` are small maps a host can draw.

Self-generated by `tools/build_netcdf4_string_list_fixture.py` (run from the
repo root; needs `netCDF4`), with netCDF4 1.7.4 over libnetcdf 4.9.3 and
HDF5 1.14.6; the build is reproducible byte for byte. There is **no upstream
provenance or licensing constraint**. The sibling
`netcdf4_string_lists.oracle.json` is every attribute of this file and of
`netcdf4_string_attributes.nc` (read, not rewritten) with two oracles: its
type as netCDF-C's `nc_inq_atttype` reports it, asked of the libnetcdf the
`netCDF4` wheel loads through `ctypes` and named as `ncdump` names it
(`string` for `NC_STRING`), and its value as netCDF4-python reads it back.
The oracle also covers `h5py_string_attributes.h5` (read, not rewritten),
for its fixed-length strings with dimensions. netCDF-C's type for a string
attribute follows the dataspace: a fixed-length string without dimensions is
`NC_CHAR`, and one with dimensions is `NC_STRING` (`fixed_list` there is
`string`), as a 1-D list of one is when probed the same way; a
variable-length string is always `NC_STRING`.
`tests/hdf5_string_attributes.rs` holds the reader to both, and
`crates/fieldglass/tests/axis_values.rs` holds what a time axis is handed.

What a multi-element `calendar` or `units` means is not defined by CF. CF 1.12
§2.2 allows a string attribute to be a 1-D list ("only n=1 is allowed for an
attribute"), but §3.1 defines the value of `units` as "a string that can be
recognized by the UDUNITS package", and §4.4 converts a time with "the
calendar attribute of the time coordinate variable", one calendar; neither
says what a list of them means. The references checked against this file, xarray 2026.7.0 with cftime
1.6.5 and netCDF4-python 1.7.4, do not take the first element:
`xarray.open_dataset` refuses the file ("unable to decode time units 'days
since 2000-01-01' with "calendar ['noleap', '360_day']""), `netCDF4.num2date`
fails on the list, and xarray leaves `step`, whose units are a list, undecoded
as plain numbers. Fieldglass does not pick one either: such an attribute is
every element as `ncdump` prints it, a calendar and a unit no host recognizes,
so the time is not dated and the elements stay in view.

## Unread axis attribute fixture (`netcdf4_unread_axes.nc`)

Target for #1687: axes whose placing or dating attributes the reader could
not read, kept with the file. `tas(time, y, x)` and `pr(step, y, x)` are
drawn over dimension scales. The projected coordinates `y` and `x`, in
metres, lose their `units` and `standard_name`: the length in each of those
four global-heap IDs is one more than its object holds, which the reader
refuses (#1569), so by their names alone they read as latitude and
longitude. `time`'s `units` and `step`'s `calendar` are stored as two
fixed-length strings whose dataspace is patched to declare three, so the
data is short and the reader keeps the first element and names it as read
in part (#1689).

Self-generated by `tools/build_netcdf4_unread_axes_fixture.py` (run from the
repo root; needs `h5py` and `numpy`), with h5py 3.16.0 over HDF5 2.0.0; the
build is reproducible byte for byte. There is **no upstream provenance or
licensing constraint**. `crates/fieldglass/tests/axis_values.rs` holds what
each axis and drawn variable is handed, and the conformance suite records
the same for every host.

## No-degrees coordinate fixture (`netcdf_values_no_degrees.nc`)

Target for #1727: 1-D coordinates holding values no latitude or longitude
can, which placement refuses (#1719), in the arrangements where the
variable list says why and where it says nothing. `bare(y, x)` is over a
`y` of -1000 to 1000 and an `x` of -2000 to 2000 that have no attributes at
all, so they read as latitude and longitude by their names with nothing
lost. `attributed(lat, lon)` is over a `lat` that states `degrees_north`
and holds 0 to 2000, and a real `lon`. `section(time, lat)`,
`hovmoller(time, x)` and `profile(lat, time)` put time on one axis, so they
are not placed whatever the values hold. `T2(south_north, west_east)` is a
WRF Lambert domain stated by the file's globals, whose 1-D `south_north`
and `west_east` read as latitude and longitude by their `axis` and hold
meters; WRF places it ahead of them.

Self-generated by `tools/build_netcdf_values_no_degrees_fixture.py` (run from
the repo root; needs `netCDF4` and `numpy`), with netCDF4-python 1.7.4 over
libnetcdf 4.9.3, as a classic (CDF-1) file; the build is reproducible byte
for byte. There is **no upstream provenance or licensing constraint**.
`crates/fieldglass/tests/not_placed.rs` holds what each variable says.

## Dimension-list fixture (`hdf5_dimension_lists.h5`)

Target for #1698. Nine variables `v0` to `v8`, each `float32` [2, 3] on the
dimension scales `y` and `x`, so the file holds 18 `DIMENSION_LIST`
references, which libhdf5 writes into one global-heap collection. The format
is the default (superblock version 0, version-1 object headers), whose headers
carry no checksum, so a test can rewrite a reference in place.

Self-generated by `tools/build_hdf5_dimension_lists_fixture.py` (run from the
repo root; needs `h5py`), with h5py 3.16.0 over libhdf5 2.0.0; the build is
reproducible byte for byte. There is **no upstream provenance or licensing
constraint**.

`crates/fieldglass/tests/dimension_lists_in_many_collections.rs` moves each
reference into a collection of its own, appended to the file in memory, with
65,534 other objects after it, every index distinct: 1,179,630 objects in the
collections the references name. 18 is the fewest references that pass
1,048,576 that way, since a collection holds at most 65,535 objects with
distinct indices. From #1549 the reader held every collection one resolution's
references read to 1,048,576 object headers together, and refused that file.
0.6.0, and the reader since #1698, hold each collection to that many, and open
it on `y` and `x`. String attributes still share the budget across their
collections; one past it is named on its variable, not dropped. libhdf5
writes files like it: it grows a collection to 64 KiB, 2,730 one-byte
strings, and a variable's references land in the collection with room, which
string data written after them fills. A file of 400 such
variables, each followed by 2,729 strings, holds 1,089,440 objects in the 400
collections its references name. It was measured, not committed (45 MB).

## Numeric calendar fixture (`netcdf_numeric_calendar.nc`)

Target for #1645: a time whose `calendar` attribute is a number, which CF
4.4.1 does not allow (it makes `calendar` a string). A classic (CDF-1) file.
`time(time)` has `int calendar = 360`, `time2(time2)` has
`int calendar = 1, 2`, and `time3(time3)` has a zero-length `int calendar`
(`ncdump` prints `time3:calendar = ;`), all `days since 2000-01-01` with the
values 0 and 360. `t(time, lat, lon)`, `u(time2, lat, lon)` and
`v(time3, lat, lon)` are drawn over them.

Self-generated by `tools/build_netcdf_numeric_calendar_fixture.py` (run from
the repo root; needs `netCDF4` and `numpy`), with netCDF4-python 1.7.4 over
netCDF-C 4.9.3; the build is reproducible byte for byte. There is **no
upstream provenance or licensing constraint**. netCDF4 reads all three attributes
back as `int32`. `crates/fieldglass/tests/axis_values.rs` holds that none of
the three times is dated and what each says, and the extension's
`left-out-notes` suite holds the same for `t` and `u` through the editor.

## Scale-offset listing fixture (`hdf5_scale_offset_listing.h5`)

Target for #1855. The reader does not decode HDF5's scale-offset filter
(id 6). A variable stored through it is still listed, and is named in
`AttributesNotRead::undecodable` with the refusal a read of it gives. This file holds the cases where that rule could
go wrong. Every dataset is `float32`.

| Dataset | Shape | Pipeline | Listed |
| --- | --- | --- | --- |
| `x` | [6], the dimension scale of axis 1 | scale-offset | undecodable, and still the dimension `x` |
| `y` | [4], the dimension scale of axis 0 | none | as a variable |
| `field` | [4, 6] on `y`, `x` | deflate | as a variable, on `y` and `x` |
| `packed` | [4, 6] on `y`, `x` | scale-offset, written | undecodable |
| `unwritten` | [4, 6], chunks [2, 3] | scale-offset, no chunk written | not named; reads as its fill value, -1 |
| `skipped` | [4, 6], one chunk | scale-offset, chunk written with filter mask 1 | not named; reads as stored |

The format is libver `latest`, so `skipped` gets a single-chunk index, which
keeps its chunk's filter mask in the layout message, and the other chunked
datasets get fixed-array indexes. `skipped`'s chunk is written with
`write_direct_chunk`, so it skipped the filter and holds its values as they
are.

Self-generated by `tools/build_hdf5_scale_offset_listing_fixture.py` (run
from the repo root; needs `h5py`), with h5py 3.16.0 over libhdf5 2.0.0; the
build is reproducible byte for byte. There is **no upstream provenance or
licensing constraint**. The builder reads every dataset back through h5py and
checks it. `tests/hdf5_unsupported_filter.rs` holds the listing and the reads.

## Optional-filter listing fixture (`hdf5_optional_filter_listing.h5`)

Target for #1855. For a dataset of several chunks whose pipeline holds a
filter this reader does not decode, the listing reads the first allocated
chunk's filter mask from the chunk index, since libhdf5 skips a filter it
lacks on every chunk. Both datasets are `float32` [4, 6] in chunks of [2, 3]
(four chunks, a fixed-array index), every chunk with filter mask 1, so both
read as `0.25 * k` and neither is named.

| Dataset | Filter | Flags | Listed |
| --- | --- | --- | --- |
| `plugin_optional` | 32099, a third-party id no build has | optional, so libhdf5 skipped it on every chunk at write | not named |
| `mandatory_skipped` | scale-offset (6), chunks written with `write_direct_chunk` | mandatory | not named |

Self-generated by `tools/build_hdf5_optional_filter_fixture.py` (run from
the repo root; needs `h5py`), with h5py 3.16.0 over libhdf5 2.0.0; the build
is reproducible byte for byte. There is **no upstream provenance or
licensing constraint**. The builder checks each dataset's filter, flags and
chunk masks, and reads both back through h5py.

## Filters-ran fixtures (`hdf5_lz4_chunks.h5`, `netcdf4_bzip2_chunks.nc`, `hdf5_lz4_first_chunk_skipped.h5`)

Target for #1855, the other side of the optional-filter fixture. h5py with
hdf5plugin, and netCDF-C, set a third-party filter optional
(`H5Z_FLAG_OPTIONAL`), and with the plugin present it runs on every chunk.
Every dataset is `float32` [4, 6] in chunks of [2, 3] holding `0.25 * k`,
every chunk with filter mask 0 unless the table says otherwise, so each is
named undecodable and a read of it refuses the filter.

| File | Dataset | Filter | Chunk index |
| --- | --- | --- | --- |
| `hdf5_lz4_chunks.h5` | `lz4` | hdf5plugin LZ4 (32004) | fixed array |
| `hdf5_lz4_chunks.h5` | `lz4_unlimited` | hdf5plugin LZ4 (32004), first dimension unlimited | extensible array |
| `hdf5_lz4_chunks.h5` | `lz4_btree` | hdf5plugin LZ4 (32004), earliest file format | version-1 B-tree |
| `netcdf4_bzip2_chunks.nc` | `bz` on `y` and `x` | netCDF-C bzip2 (307), from netCDF4-python `compression="bzip2"` | version-1 B-tree |
| `hdf5_lz4_first_chunk_skipped.h5` | `fa_first_skipped` | hdf5plugin LZ4 (32004), first chunk skipped it | fixed array |
| `hdf5_lz4_first_chunk_skipped.h5` | `ea_first_skipped` | hdf5plugin LZ4 (32004), first chunk skipped it, first dimension unlimited | extensible array |
| `hdf5_lz4_first_chunk_skipped.h5` | `bt_first_skipped` | hdf5plugin LZ4 (32004), first chunk skipped it, earliest file format | version-1 B-tree |

In `hdf5_lz4_first_chunk_skipped.h5` the first chunk is rewritten with
`write_direct_chunk`, unfiltered and with filter mask 1, as libhdf5 leaves a
chunk an optional filter failed on. The other three chunks ran LZ4, so each
dataset is still named undecodable and a read of it refuses the filter at
its second chunk.

Self-generated by `tools/build_hdf5_plugin_filters_ran_fixtures.py` (run from
the repo root; needs `h5py`, `hdf5plugin` and `netCDF4`), with h5py 3.16.0,
hdf5plugin 7.0.0 and netCDF4 1.7.4 (netCDF-C 4.9.3) over libhdf5 2.0.0; the
build is reproducible byte for byte. There is **no upstream provenance or
licensing constraint**. The builder checks each dataset's filter, its
optional flag and its chunk masks, and reads each back through the library
that wrote it.

## CF projected mapping fixture (`cf_projected_mappings.nc`)

Target for #1978: CF `grid_mapping`s placed by their projection parameters.
One `float32` variable of 3 x 4 cells (values 0 to 11, row by row) per
mapping, each on its own 1-D `x_<name>` and `y_<name>` axes
(`projection_x_coordinate`, `projection_y_coordinate`) and its own
`crs_<name>` mapping variable.

| Variable | Mapping | Figure of the Earth | Axes | Placed |
| --- | --- | --- | --- | --- |
| `lcc` | `lambert_conformal_conic`, parallels 33 and 45, origin 40 N 97 W, false origin 500 km, 300 km | `earth_radius` 6 371 229 m | m, rows south to north | yes |
| `lcc_1sp` | `lambert_conformal_conic`, one parallel 25, origin 25 N 95 W | `semi_major_axis` alone, a sphere | m, rows north to south | yes |
| `lcc_km` | `lcc` with its axes and false origin in kilometres | as `lcc` | km | yes, as `lcc` |
| `lcc_ellipsoid` | as `lcc` | WGS 84 (`semi_major_axis`, `inverse_flattening`) | m | no, until #1982 |
| `lcc_no_earth` | as `lcc` | none | m | no |
| `lcc_uneven` | as `lcc` | as `lcc` | `x` not evenly spaced | no |
| `lcc_prime_meridian` | as `lcc`, with `longitude_of_prime_meridian` 2.337229167 (Paris) | as `lcc` | m | no: longitudes are not shifted to Greenwich |
| `lcc_ellipsoid_nan_axis` | as `lcc_ellipsoid` | WGS 84 | `x` holds a NaN | no, and no error: refused before the axis is read |
| `lcc_nan_axis` | as `lcc` | as `lcc` | `x` holds a NaN | no: the read refuses the axis |
| `lcc_km_f32` | `lcc` in kilometres | as `lcc` | `f32` km, 3 m cells 4000 km east | yes |
| `lcc_south` | `lambert_conformal_conic`, parallels -10 and -40, origin 25 S 135 E | sphere | m, rows north to south | yes |
| `polar` | `polar_stereographic`, north, `standard_parallel` 60, meridian 105 W | sphere | m | yes |
| `polar_south_k` | `polar_stereographic`, south, `scale_factor_at_projection_origin` 0.97, `straight_vertical_longitude_from_pole` 0, false origin 200 km, -100 km | sphere | m, rows north to south | yes |
| `tmerc` | `transverse_mercator`, UTM zone 33N | WGS 84 | m, rows north to south | yes |
| `laea` | `lambert_azimuthal_equal_area`, LAEA Europe (EPSG:3035) | GRS 1980 (`semi_major_axis`, `semi_minor_axis`) | m | yes |
| `merc` | `mercator`, `standard_parallel` 30, meridian 100 E, false origin 1 km, 2 km | sphere | m | yes |

Self-generated by `tools/build_crs_fixtures.py` (run from the repo root;
needs Docker and `netCDF4`), with netCDF4 1.7.4 (netCDF-C 4.9.3), as classic
NetCDF. The build is reproducible byte for byte. There is **no upstream
provenance or licensing constraint**.

The oracle, `cf_projected_mappings.nc.gdal.ref.json`, is GDAL 3.12.2's
`gdaltransform`, from the official Docker image
`ghcr.io/osgeo/gdal:ubuntu-small-3.12.2` pinned by digest (the same pin as
the GeoTIFF fixtures), run with no network. For each placed variable it takes
the `x` and `y` of the cells at the four corners and the middle to longitude
and latitude, from the PROJ string the mapping's attributes name under CF 1.11
Appendix F, on the mapping's own figure of the Earth. That image is GDAL's
small build, which has no netCDF driver, so the builder writes the PROJ
string for each mapping by hand rather than letting GDAL read the
attributes; the strings are in the builder and in the oracle. The kilometre
twin and the three refusals have no GDAL oracle: `lcc_km` is checked against
`lcc` under CF's rule that the false easting and northing are in the unit
of the projection coordinates, and the refusals against the spec (an
ellipsoidal cone is not placed until #1982, CF leaves an unstated figure of
the Earth unknown, and an uneven axis is no grid).

The placement matches GDAL to 6e-9 degrees (under a millimetre) for `laea`,
and to 6e-13 degrees or better for the rest.

`semi_major_axis` alone is read as a sphere of that radius (`lcc_1sp`), as
CF Appendix F describes it and as GDAL reads it. pyproj's `CRS.from_cf`
reads the same attributes as plain WGS 84 (pyproj 3.7.2), ignoring the radius, so a
check through pyproj would disagree with this fixture by up to a few
kilometres; GDAL is the oracle here.

**Known divergence from PROJ: a south-pole stereographic true at the
equator.** A CF `polar_stereographic` with `latitude_of_projection_origin`
-90 and `standard_parallel` 0 is EPSG's polar stereographic variant B
(method 9829) true at the equator, which EPSG places on the south pole when
the standard parallel is not north of the equator. PROJ 9.7.1 puts
`+proj=stere +lat_0=-90 +lat_ts=0` on the north pole instead (`cs2cs` takes
`0 0` to 90 N). Fieldglass follows EPSG and places it on the south pole, as
`a_south_pole_stereographic_true_at_the_equator_is_on_the_south_pole` in
`fieldglass-core`'s `projection/crs.rs` pins; no fixture here has that
mapping, since GDAL would be the wrong oracle for it. The GeoTIFF fixtures'
`NOTICE.md` records the same case from the GeoTIFF side.

## `h5py_many_empty_strings.h5`

Target for #1733: a list of strings far longer than a page shows, in a small
file. The root group's attribute `empties` is a fixed-length string array
(`S1`) of 100,000 empty strings, one zero byte each, in about 100 KB;
`pair` is a two-element list beside it. Written with `libver="latest"`, so
HDF5 keeps an attribute this large in dense storage. The metadata page shows a
bounded number of a list's strings and counts the rest, and the Node addon
sends it only those; `tests/hdf5_string_attributes.rs` and the napi handle
tests read it.

Self-generated by `tools/build_h5py_many_empty_strings_fixture.py` (run from
the repo root; needs `h5py`), with h5py 3.16.0 over HDF5 2.0.0; the build is
reproducible byte for byte. There is **no upstream provenance or licensing
constraint**.

## Shared-message fixtures (`hdf5_committed_datatype.h5`, `hdf5_committed_datatype_v1.h5`, `hdf5_committed_datatype_latest.h5`, `hdf5_sohm.h5`, `hdf5_shared_budget.h5`)

Targets for #2290: header messages that are shared, so their body is a Shared
Message record naming where the message is, rather than the message.
`tests/hdf5_shared_messages.rs` reads them, and the corpus tests
(`region_reads.rs`, the napi characterization golden) list them.

- `hdf5_committed_datatype.h5` (earliest format) and
  `hdf5_committed_datatype_latest.h5` (`libver="latest"`): the committed
  datatype `mytype` (`<f4`), the dataset `committed` of that type holding
  `arange(6)` as 2 x 3, `plain` (`<i2`, `arange(4)`), the committed compound
  type `pair_t` and the dataset `pairs` of it, the root attribute
  `committed_attr = 1.5` of the committed type, and on `committed` the
  attributes `scale = 2.5` (committed type) and `units = "m"`. The latest
  file adds `a0` to `a9` (`= k`, committed type) on `committed`, which puts
  its attributes in dense storage. libhdf5 writes each dataset's datatype as
  a shared message, and each attribute of a committed type with attribute
  message flag bit 0 set (version 2 in the earliest file, 3 in the latest).
- `hdf5_committed_datatype_v1.h5`: `hdf5_committed_datatype.h5` with the
  record of `committed`'s datatype rewritten by the builder as a version-1
  Shared Message record, which libhdf5 1.4.5 to 1.6.2 wrote: version 1, type
  0, six reserved bytes, an unused link name offset of "Size of Lengths" (8)
  bytes, then the address of `mytype` (HDF5 File Format Specification 4.0,
  IV.A.2; libhdf5 `H5O__shared_decode` reads it so). The 24-byte record
  takes the room of the 8-byte fill value message after it, and the 8 bytes
  left become a null message. h5py reads `committed` through it as
  `arange(6)`, the oracle that the address follows the name offset.
- `hdf5_sohm.h5`: a file whose creation property list has one shared object
  header message index for every shareable type (dataspace, datatype, fill
  value, filter pipeline, attribute) at a minimum size of 1 byte. `v0` to `v2`
  are `<f4` 2 x 3 datasets, gzip-compressed in 1 x 3 chunks, holding
  `arange(6) + i`, each with `units = "m"`, `triple = [0, 1, 2]` and `a0` to
  `a9` (`float64(k)`), which puts its attributes in dense storage; `lzf0` and
  `lzf1` are 8 x 128 zeros compressed with LZF, which this reader does not
  decode; `fill0` and `fill1` are `<f4` 2 x 3 with the fill value -9 and only
  their first row written; the root has `title = "t"` and `triple`. libhdf5 stores in the
  shared message heap the dataspaces, datatypes, fill values and filter
  pipelines the datasets share, and every attribute: the root's compact
  attribute messages are shared records, the datasets' dense attribute
  records are flagged shared and name the heap's object, and each attribute
  stored there shares its own datatype and dataspace.

- `hdf5_shared_budget.h5` (earliest format): the committed compound type
  `big_t` of 500 `<f8` members, a datatype message of about 34 KB, and the
  `<f4` datasets `d0` to `d7` (`arange(3)`), each with 100 attributes `a000`
  to `a099` of type `big_t` and a null dataspace. The 800 attribute records
  name the one message: 27 MB to read through from a 70 KB file, past one
  listing's budget for shared messages, where each dataset alone is not.

Self-generated by `tools/build_hdf5_shared_message_fixtures.py` (run from the
repo root; needs `h5py`), with h5py 3.16.0 over HDF5 2.0.0. The
earliest-format files rebuild byte for byte; the latest-format ones differ
only in the object header timestamps libhdf5 writes. h5py has no API for
shared object header
messages, so the builder calls `H5Pset_shared_mesg_nindexes` and
`H5Pset_shared_mesg_index` through ctypes on the libhdf5 h5py loaded. Every
value pinned in the test is read back through h5py by the builder, which is
the oracle. There is **no upstream provenance or licensing constraint**.

Known divergences from the HDF5 File Format Specification 3.0 (IV.A.2, Shared
Message):

- **Version 2, type 2.** The specification defines only type 0 ("Message
  stored in another object's header") for version 2. libhdf5 since 1.8 writes
  version 2 with type 2 for every committed message (`H5O__shared_encode`
  writes `H5O_SHARE_TYPE_COMMITTED`, which is 2), and reads any version-2 type
  but 1 as committed. Every committed datatype in these fixtures is version 2,
  type 2. Fieldglass reads version 2 types 0 and 2 as committed and refuses the
  others as damage.
- **Message type flags of an index.** The specification (III.I) gives bits 0
  to 4 of an index's "Message Type Flags" to dataspace, datatype, fill value,
  filter pipeline and attribute. libhdf5 sets bit `t` for message type `t`
  instead (`H5SM__type_to_flag`; `H5O_SHMESG_SDSPACE_FLAG` is `1 << 0x0001`
  in `H5Opublic.h`), writes that to the file, and is the only writer of the
  table. `hdf5_sohm.h5`'s index has flags `0x182a`. Fieldglass reads
  libhdf5's bits; the two cannot both be read, as bit 1 is a dataspace to one
  and a datatype to the other.
- **Number of messages in an index.** The specification's table layout leaves
  the width of a shared message index's "Number of Messages" field unclear;
  libhdf5 (`H5SM__cache_table_deserialize`) reads 2 bytes, and so does
  Fieldglass. Only the index's heap address and message types are used.

## Declined dimension-scale fixtures (`hdf5_shared_budget_declined.h5`, `hdf5_null_dataspace_scale.h5`, `hdf5_sohm_declined.h5`)

Two small HDF5 files for the dimension scales the reader leaves out (#2273),
written by h5py 3.16.0 (libhdf5 2.0.0, from the h5py wheel), earliest file
format unless noted. Built by `tools/build_hdf5_declined_scale_fixtures.py`
(run from the repo root under a memory limit; needs `h5py`). The first two
rebuild byte for byte.

- `hdf5_shared_budget_declined.h5`: the committed compound type `big_t` of 500
  `<f8` members, as in `hdf5_shared_budget.h5`; `a0` to `a7`, variable-length
  string datasets of length 2, each with 100 attributes `b000` to `b099` of
  type `big_t` on the null dataspace; and `z`, a `<f4` 2 x 3 dataset of zeros
  with `units = "m"` and one attribute `big` of type `big_t`. The reader leaves
  the string datasets out for their type and reads only the attributes that
  say whether each is a dimension scale, so their 24 MB of shared datatypes do
  not spend the listing's budget for shared messages, and `z`'s `big` is read.
  `tests/hdf5_shared_messages.rs` checks it. h5py reads all 800 attributes.
- `hdf5_null_dataspace_scale.h5`: `y`, a dimension scale on the null
  dataspace (`h5py.Empty("<f8")`, `make_scale`); `x`, a scale of `arange(5)`;
  and `v`, a `<f4` 4 x 5 dataset of `arange(20)` with `y` attached to its
  first axis and `x` to its second. libhdf5 accepts the attachment, and h5py
  reads `v`'s dimensions back as `/y` and `/x`. netCDF-C 4.9.3
  (netCDF4-python 1.7.4) crashes opening the file, so there is no netCDF
  oracle. The reader declines the null dataspace, so `v` is on anonymous axes
  with a note that a dimension was not read;
  `crates/fieldglass/tests/damaged_dimension_list.rs` checks it through
  `Session`.
- `hdf5_sohm_declined.h5`: a file whose creation property list has one shared
  object header message index, for attribute messages at a minimum size of 1
  byte, set through ctypes into the libhdf5 h5py loaded, as for
  `hdf5_sohm.h5`. `a0000` to `a0399` are variable-length string datasets of
  length 2, each with `big`, 7,000 `<f8` ones, so all 400 share one 56 KB
  attribute message in the shared message heap. `z` is a `<f4` 2 x 3 dataset
  of zeros with `units = "m"` and `zbig`, 7,000 `<f8` minus ones. The reader
  reads the shared message once for the datasets it leaves out, charged apart
  from what `z` reads, so `z`'s attributes are all read;
  `tests/hdf5_shared_messages.rs` and `src/hdf5/attribute.rs` check it. h5py
  reads every attribute back. Object header timestamps are turned off, but
  libhdf5 still writes them in the superblock extension's header, so a
  rebuild differs in those four timestamps and that header's checksum.

## Damaged dataset and attribute headers (patched `hdf5_no_userblock_earliest.h5`)

No file is committed for #2331. `crates/fieldglass/tests/damaged_dataset_header.rs`
patches the bytes of `hdf5_no_userblock_earliest.h5` (see the userblock
fixtures above) in the test, one kind of damage per case, and checks the old
bytes first so a rebuilt fixture fails there instead of patching the wrong
place. The cases: `v`'s dataspace with class 3, version 0, a scalar or null
class stating rank 2, and rank 9 so its dimensions run past the message;
`v`'s datatype with the reserved class 12, version 0, or its message turned
into a NIL message; `y`'s datatype with class 12; `units`' datatype with
class 12 or a datatype size of 255, past its message; `scale`'s float turned
into a fixed-point type of zero bits; and `scale`'s message shortened before
its value, the freed 8 bytes made a NIL message counted in `v`'s header.

The oracle is h5py 3.16.0 (libhdf5 2.0.0) on the same bytes. It refuses to
open the damaged dataset and opens every other one. For a damaged attribute
it refuses to iterate the attributes of that object, and reads every other
object's. Fieldglass leaves out the damaged dataset, or the damaged
attribute alone, and names it. That last part is a known divergence: each
attribute message stands on its own (HDF5 file format specification 4.0,
IV.A.3.m), so the object's other attributes are still read. netCDF-C fails
the whole file on all of them ("NetCDF: HDF error").

The same test patches the file for #2399, a dataspace or number type the
format rules out. `v`'s first maximum extent, at 848, set from 4 to 3 under
a current extent of 4: h5py refuses `v` ("dataspace dim 0 size of 4 is
greater than maxdim size of 3"). `v`'s float (the datatype body at 1680)
with its sign bit at 32, mantissa normalization 3, a version-3 message
with byte-order bit 6 set and bit 0 clear, an exponent of 0 bits, its
mantissa at bit 10, or its exponent at bit 22 over the mantissa: h5py
refuses `v` for each ("sign bit position out of bounds", "unknown
floating-point normalization", "bad byte order for datatype message",
"exponent size can't be zero", "mantissa range out of bounds", "mantissa and
exponent positions overlap"). `c`'s integer, at 6752, with a size of 0
bytes: h5py refuses `c` ("invalid datatype size"). `scale`'s float with its
sign bit at 64: h5py refuses to iterate `v`'s attributes. Fieldglass leaves
each dataset out as damaged and names the attribute. A layout that keeps to
the format's rules is not damage, and h5py opens `v` in each of these:
a 5-byte element, an exponent of 1 bit, and a maximum extent of 9 over a
current 4. Fieldglass declines the two floats as a type it doesn't read,
and reads the last. Bit 6 set before version 3 and a precision of 40 bits
were in this list too; since #2413 Fieldglass reads them (below).

Where the format and libhdf5 2.0.0 draw the line apart for #2399, this is
what Fieldglass does, and why:

- libhdf5 refuses an integer or float whose unused bits are more than half
  its element ("datatype has unusually large # of unused bits", for example
  16 bits in a 5-byte element). That is an integrity heuristic of the
  library, which `H5Pset_relax_file_integrity_checks` turns off, not a rule
  of the format, so Fieldglass declines such a type as one it doesn't read.
  In the single-byte sweep below it is 276 of the cases. This is a known
  divergence.
- The format places a float's value "within the datatype" (IV.A.3.d, the
  floating-point Bit Offset and Bit Precision), and libhdf5 checks neither
  field. A float whose offset or precision runs past its element is still
  not damage: the sign, exponent and mantissa locations, which are checked,
  place the value unambiguously in the element, and the offset and
  precision add nothing a reader needs. Since #2413 Fieldglass reads such a
  float through those locations, at offset 0 with the element's width, and
  lists a `repaired` finding (`hdf5.datatype.float-bits`) with the offset
  and precision the file states and the ones it used.

  **Known divergence, a whole class:** a float whose offset and precision
  fit inside the element (offset + precision at most its bits) but are not
  offset 0 at the element's full width, while its sign, exponent and
  mantissa sit at the IEEE positions. Then the two descriptions disagree:
  the offset and precision call some of the bits the mantissa or sign
  occupies padding. Fieldglass declines every such float as non-IEEE.
  h5py 3.16.0 (libhdf5 2.0.0) reads each one to the IEEE values, as the
  positions give them; measured on `v` at offset 1 with precision 31,
  offset 8 with 24, offset 0 with 24, offset 4 with 28, offset 0 with 31
  and offset 16 with 16. Offset 16 with precision 24 is not in the class:
  together they run past the element (40 bits), so that one is read with a
  finding.
- Byte-order bit 6 is defined from datatype message version 3 ("Used when
  a VAX byte-ordered type needs to be encoded"). libhdf5 ignores it in an
  older message and takes the order from bit 0 alone
  (`H5O__dtype_decode_helper`). Since #2413 Fieldglass does the same and
  lists a `repaired` finding (`hdf5.datatype.float-byte-order`). In version
  3 and later, bit 6 without bit 0 is reserved, and damage.
- An integer of precision 0 is damage and a float of precision 0 is
  declined as non-IEEE, both as libhdf5 treats them ("precision is zero"
  for an integer; a float's precision is not checked), though the format
  states the two fields alike.
- The bits the format reserves as zero (fixed-point bits 4 to 23,
  floating-point bits 7 and 16 to 23) are not checked, as libhdf5 does not
  check them.
- An exponent or a mantissa of 0 bits is damage. The format gives those
  sizes no lower bound; this follows libhdf5 ("exponent size can't be
  zero", "mantissa size can't be zero") where the format is silent.

The sweep for #2399 is the one the #2331 review ran: every byte of the
dataspace and datatype messages of `c`, `v`, `x` and `y`, their message
headers included, each set to a spread of single-byte values (about 18 per
byte, 4,987 files in all), opened with h5py and with `Session::open` before
and after the change. 1,115 cases moved:
805 dataspaces with a current extent past its maximum, from listed as valid
to left out as damaged, and 310 numeric types from declined to left out as
damaged. h5py refuses the dataset in every one of the 1,115, for the rule
the reason names. No case h5py opens changed.

For #2413, `a_float_read_past_its_offset_precision_or_bit_6_says_so` in the
same test patches `v`'s float (at 1680) seven ways: precision 40; offset 1;
offset 200; offset and precision both 65535; bit 6 without bit 0 in a
version-1 message; the same with the message made version 2; and bits 6
and 0 in a version-1 message together with precision 40. h5py 3.16.0
(libhdf5 2.0.0) opens `v` as `float32` in each and reads 0, 0.5, 1, 1.5
and on to 9.5, the values as written, except the last, which it reads as
big-endian (`>f4`), each value's four bytes reversed (0.5 reads as
8.83e-44). Fieldglass reads the same values in each case, and lists one
finding per field read past. On the same bytes h5py reads precision 24 at
offset 8 to the IEEE values too, and refuses precision 0 ("unusually large
# of unused bits") and bit 6 without bit 0 in version 3 ("bad byte order
for datatype message"); Fieldglass declines the first two and leaves the
third out as damaged. The probe opened each patched file from memory with
h5py, under a 4 GB memory cap.

`hdf5_float_offset_attributes.h5` (built by
`tools/build_hdf5_float_offset_fixture.py`, 2,432 bytes, reproducible) is
for the attribute half of #2413. h5py writes it in the earliest format: a
2 x 2 float32 `v` holding 0, 1, -999 and 3, with `_FillValue` = -999 and
`scale_factor` = 2, a root attribute `offset_global` = 0.5 and an
attribute `offset_group` = 1.5 on group `g`. Every one of those five
float32 datatype messages then has its bit offset set from 0 to 1. h5py
3.16.0 (libhdf5 2.0.0) reads them all as written. Fieldglass reads each
the same way and lists five `hdf5.datatype.float-bits` findings: `v`'s own
type and its two attributes at the variable `v`, the root attribute and
`g`'s at no variable, with `/` and `/g` as their object. Through `Session`,
`v` reads `[0, 2, masked, 6]`, the fill masked and the rest scaled, as it
does unpatched. Checked by
`an_attribute_float_read_past_its_offset_is_read_and_named`
(`crates/fieldglass/tests/damaged_dataset_header.rs`). `an_attribute_left_out_gives_no_repair_finding` sets `_FillValue`'s
dataspace version (byte 1000) to 9, which no edition defines: the
attribute is left out and named in `v`'s note, and no finding says it was
read, so four findings remain. `tests/float_findings.rs` checks that the
findings are made once per open, over a source the probe's memo cannot
serve.

`hdf5_float_offset_slots.h5` (built by
`tools/build_hdf5_float_offset_slots_fixture.py`, 3,512 bytes, reproducible)
is for #2488. h5py writes it in the earliest format with the root objects
`a` (a dataset), `a_type` (a named 32-bit integer datatype), `b` (a group
holding the dataset `e`), `c` and `d` (datasets). Every float32 datatype
message, eight in all, then has its bit offset set from 0 to 1, as above:
the types of `a`, `/b/e`, `c` and `d`, `c`'s attribute `scale_factor`, `d`'s
`add_offset` and `scale_factor`, and `b`'s attribute `in_b`. So each object
but `a_type` gives its own `hdf5.datatype.float-bits` findings, one to three
of them.
The script prints each object's header address (`a` 800, `a_type` 1408, `b`
1448, `/b/e` 2256, `c` 2864, `d` 3144). `tests/float_findings.rs` sets the
version byte at each address in turn to 9, which no edition defines. h5py
3.16.0 (libhdf5 2.0.0) then refuses that object, and for `b` also `/b/e`,
with "bad object header version number", and reads every other object as
written. Fieldglass leaves the same object out (for `b`, with nothing in it
listed) and keeps it a slot in the dataset list, and every other variable
keeps exactly its own findings. The test also sets the first byte of `b`'s
B-tree signature (byte 1488, which the script prints) to `X`, so `b`'s
header reads and its links do not. h5py then opens `b` with its attribute
and refuses `/b/e` with "wrong B-tree signature". Fieldglass leaves `b` out
as a group whose links are damaged, with nothing in it listed, so `in_b`
gives no finding either; that is the #2403 behavior for such a group. `b`
keeps its slot, and `c` and `d` keep their own findings.

`tests/hdf5_shared_blocks.rs` patches `hdf5_hard_linked_dense_attributes.h5`
the same way for #2331: `v`'s datatype set to class 12, and its version-2
object header's checksum recomputed with `lookup3` from
`tools/build_hdf5_fixed_array_count_fixture.py`. h5py refuses both `v` and
`w`, the two links to that object, with "unknown datatype class found", and
Fieldglass leaves both out.

`tests/hdf5_shared_messages.rs` patches `hdf5_sohm.h5` for #2331 too. The
superblock extension's `OHDR` signature at 48, its header version at 52 set
to 0, and the shared message table's `SMTB` signature at 97: h5py fails to
open the file for each ("bad object header version number", "incorrect
metadata checksum"), and so does Fieldglass. The 2 x 3 dataspace in the
shared message heap's root direct block, at 30350, set to version 0 with the
block's checksum at 30104 recomputed with `lookup3`: h5py refuses `fill0`,
`fill1`, `v1` and `v2` ("wrong version number in dataspace message") and
opens `v0`, `lzf0` and `lzf1`, and Fieldglass leaves out the same four.

The Shared Message Table message's index count at 84 set from 1 to 0, with
the extension header's checksum at 93 (`lookup3` over 48..93) recomputed:
h5py fails to open the file ("incorrect metadata checksum"), and Fieldglass
fails it, saying the table message lists no table.

Two ways to lose the table while objects still share through the heap: the
table message's type at 71 set from 0x0f to 0x00 (NIL), with the checksum at
93 recomputed as 0xffb81fc7, and the superblock's extension address at 20
set to undefined, with the superblock checksum at 44 (`lookup3` over 0..44)
recomputed as 0x50e382d5. h5py opens both files, refuses `fill0`, `fill1`,
`lzf0`, `lzf1`, `v1` and `v2` ("addr undefined") and opens `v0`; Fieldglass
does the same, leaving the six out as damaged. Retyped as 0x10, a
continuation message, the same bytes no longer decode and h5py fails the
file; that is damage to the extension's header, which fails the file in
Fieldglass too.

`a_newer_superblock_extension_or_table_leaves_its_sharing_datasets_unsupported`
diverges from libhdf5 in both directions. The extension header's version at
52 set to 3: h5py fails the file. The table message's version at 75 set to
1, with the checksum recomputed: h5py opens all seven datasets. In both,
Fieldglass opens the file and leaves out the six that share through the
table as unsupported, as it treats any version above the newest it reads
(#1061).

## Virtual dataset fixture (`hdf5_virtual_dataset.h5`)

Target for #2389. HDF5's virtual dataset layout (layout class 3, HDF5 1.10)
maps a dataset's values from other datasets, and this reader does not read
it. Every dataset is `float32`.

| Dataset | Shape | Storage | Listed |
| --- | --- | --- | --- |
| `y` | [4], the dimension scale of axis 0 | contiguous | as a coordinate |
| `x` | [6], the dimension scale of axis 1 | contiguous | as a coordinate |
| `west` | [4, 3] | contiguous, `0.25 * k` | as a variable |
| `east` | [4, 3] | contiguous, `100 + 0.25 * k` | as a variable |
| `field` | [4, 6] on `y`, `x` | contiguous, `50 + 0.25 * k` | as a variable |
| `mosaic` | [4, 6] on `y`, `x` | virtual: columns 0 to 2 map `west`, 3 to 5 `east`, both in this file (source file `.`), fill -1 | as a variable, marked unreadable as `virtual_dataset` (#2444) |

`mosaic` is listed, so every index is as it would be in a build that reads
it, and named in `undecodable` with the refusal a read of it gives,
`HDF5 virtual dataset layout (class 3) is not read`. Before #2444 the
listing did not read its layout, and only the read refused it.

Self-generated by `tools/build_hdf5_virtual_dataset_fixture.py` (run from
the repo root; needs `h5py`), with h5py 3.16.0 over libhdf5 2.0.0, libver
`latest`; the build is reproducible byte for byte. There is **no upstream
provenance or licensing constraint**. The builder reads `mosaic` back through
h5py and checks it is `west` and `east` side by side.
`crates/fieldglass/tests/virtual_dataset.rs` holds the listing and the read.

## External storage fixture (`hdf5_external_storage.h5`)

Target for #2444. HDF5 can keep a contiguous dataset's values in other files,
named by its External Data Files message (format specification 4.0,
IV.A.2.h). Its data layout is then contiguous with no address. libhdf5 reads
the values from the named files; this reader does not, and refuses the
dataset. Every dataset but `names` and `packed_names` is `float32`.

| Dataset | Shape | Storage | Listed |
| --- | --- | --- | --- |
| `y` | [4], the dimension scale of axis 0 | contiguous | as a coordinate |
| `x` | [6], the dimension scale of axis 1 | contiguous | as a coordinate |
| `z` | [2], a dimension scale, `10`, `20` | external: 8 bytes in `hdf5_external_storage_z.bin` | as a coordinate, named undecodable as `external_storage`; an axis on it has no coordinates |
| `field` | [4, 6] on `y`, `x` | contiguous, `50 + 0.25 * k` | as a variable |
| `layered` | [2, 4, 6] on `z`, `y`, `x` | contiguous, `200 + 0.25 * k` | as a variable |
| `outside` | [4, 6] on `y`, `x` | external: 96 bytes at offset 0 of `hdf5_external_storage.bin`, `0.25 * k` | as a variable, marked unreadable as `external_storage` |
| `unwritten` | [4, 6] on `y`, `x` | external: `hdf5_external_storage_unwritten.bin`, never written, fill value 7 | as a variable, marked unreadable as `external_storage` |
| `names` | [4, 6] on `y`, `x`, `S4` (`n000` to `n023`) | external: `hdf5_external_storage_names.bin` | as text; a read refuses it as text first |
| `packed_names` | [4, 6] on `y`, `x`, `S16` (`name 000` to `name 023`, space-padded) | one chunk, LZF-compressed (filter 32000, which this reader does not decode); its filter mask says LZF ran | as text, not named undecodable for LZF; a read refuses it as text first |

Only the `.h5` is committed. The builder writes the external files beside
it, reads `outside`, `z`, `names` and `packed_names` back through h5py to
check their values, checks that LZF ran on `packed_names`' chunk, and
deletes the external files: the reader refuses each external dataset before it
would open another file, and the golden corpus walk takes data files only.
Before #2444, a read of `outside` took its layout for storage nothing was
written to and returned 24 zeros, its fill value.

Self-generated by `tools/build_hdf5_external_storage_fixture.py` (run from
the repo root, under the memory cap; needs `h5py`), with h5py 3.16.0 over
libhdf5 2.0.0, libver `latest`; the build is reproducible byte for byte.
There is **no upstream provenance or licensing constraint**.
`crates/fieldglass/tests/external_storage.rs` holds the listing, the read,
the fetch plan and the storage description.

## A data layout message version 2 (patched `hdf5_no_userblock_earliest.h5`)

No file is committed for this #2444 case. `crates/fieldglass/tests/unread_layout_version.rs`
sets the version byte of `v`'s and `x`'s data layout messages, at 920 and
6360, from 3 to 2, checking the old bytes first. A version 2 message keeps
its layout class in its third byte, so that byte, at 922 and 6362, is set to
1, contiguous (#2578). The file's object headers are version 1, which carry
no checksum, so nothing else needs to change. Version 2 is defined by the
format and not read by this reader, so both are listed and named undecodable
as `unsupported`, and a read of `v` is refused. No reference library was run
on the patched bytes: past the class, the body is still laid out as version
3, which a version-2 reader would misread, so the case checks only that
Fieldglass refuses what it does not read, not what the bytes mean.

`an_hdf5_layout_class_follows_its_message_version` in
`crates/fieldglass/tests/damaged_is_decode.rs` (#2578) makes every
contiguous layout message of the same file version 1 or 2 and sets its third
byte, the layout class at those versions, to 0 to 4 or 255. Versions 1 and 2
define classes 0 to 2 (specification 4.0, IV.A.3.i), so 3 and above is
damage and the dataset is left out. The oracle is h5py 3.16.0 over libhdf5
2.0.0, run under a 4 GB memory cap on the file with only `v`'s and `x`'s
layout messages, at 920 and 6360, patched this way: for classes 3, 4 and 255
at both versions, opening `v` or `x` fails with "bad layout type for layout
message".

The same test sets the second byte, the dimensionality, to 0. The
specification has compact and contiguous storage store d dimension entries,
d being the dataspace rank, and chunked storage d + 1, the last being the
element size. So a chunked message of dimensionality 0 is damage and its
dataset is left out, and a contiguous one is a scalar, defined and not read.
**Known divergence from libhdf5:** h5py 3.16.0 over libhdf5 2.0.0, run the
same way on `v` and `x` with dimensionality 0, refuses classes 0, 1 and 2
alike with "dimensionality is out of range", and libhdf5 also refuses a
chunked message of dimensionality 1 ("bad dimensions for chunked storage").
Fieldglass follows the specification: only the chunked dimensionality 0 is
damage, and the others are left as a layout version it does not read. The
unit test `a_version_1_or_2_layout_cut_short_or_chunked_without_dimensions_is_corrupt`
in `src/hdf5/layout.rs` holds these cases with compact storage too, and a
message cut short of its head, address, dimensions or compact data.

## A dataspace that disagrees with its dimensions (patched `hdf5_no_userblock_earliest.h5`)

No file is committed for #2412. `crates/fieldglass/tests/dataspace_rank_and_dimensions.rs`
patches `hdf5_no_userblock_earliest.h5` in the test, checking the old bytes
first. The rank bytes of the version-1 dataspaces are at 825 (`v`), 1425
(`y`), 6281 (`x`) and 6705 (`c`), and at 993, 1041, 1753, 1561, 1617, 1961,
6417, 6473 and 6641 for the attributes. `x`'s current and maximum extent
are the 8 bytes at 6288 and 6296.

The oracle is h5py 3.16.0 (libhdf5 2.0.0), each case opened in its own
process, and netCDF4-python 1.7.4 (netCDF-C 4.9.3) on the named cases:

- `v`'s rank 0 or 1: h5py reads `v` as a scalar or as 4 values. netCDF-C
  lists it as `()` or `('y',)`, taking the first entries of its
  `DIMENSION_LIST`. Fieldglass lists `v` among the arrays no map is drawn
  from, for its rank, with the note of a damaged `DIMENSION_LIST` (#1695):
  the list has 2 axes and `v` has fewer.
- `c`'s rank 1: h5py opens `c` as 6 values and refuses to read it, as its
  chunks are rank 2. Read whole with `c[()]` under a 4 GB memory cap, the
  h5py process grew until the cap killed it (#2403). `c` has no
  `DIMENSION_LIST`. Fieldglass leaves `c` out as damaged when the file is
  listed, with "chunk rank 2 disagrees with dataset rank 1" (#2403); from
  #2412 to #2403 it was listed and refused on read. With rank 0, h5py
  refuses `c` ("number of dimensions cannot be zero") and netCDF-C fails
  the file.
- `x` or `y` made scalar: h5py reads it as one value and names it a scale
  of `v`. netCDF-C 4.9.3 aborts with heap corruption. Fieldglass lists the
  scalar as a variable and keeps `v` on anonymous axes, 4 x 5, with the
  damaged-list note.
- `x` made 5 x 1 (rank 2, flags 0, so the 24-byte message holds two
  extents, the second at 6296): h5py opens it as a 5 x 1 scale of `v`.
  Fieldglass takes the dimension as its first axis, 5, as it reads a
  netCDF-C coordinate of two dimensions (`netcdf4_multidim_coordinate.nc`
  below), and `v` stays on `y` and `x`. Made 5 x 5, it needs 200 bytes of
  its 40-byte contiguous storage; netCDF-C fails the file, and h5py reads
  25 values, 20 of them the bytes after `x`'s. Fieldglass leaves it out
  (#2403, "Damaged object headers" below).
- `x`'s extent 1, 3 or 7, its maximum the same, and for 7 its storage
  size, the 8 bytes at 6370, raised from 40 to 56 so the layout holds it:
  h5py reads `v` as 4 x 5.
  netCDF-C lists `v` as 4 x 3 for extent 3, which its dataspace
  contradicts. This is valid HDF5, which attaches a scale of any length,
  and not valid netCDF-4. Fieldglass keeps `v` on anonymous axes, 4 x 5,
  with a note giving both lengths ("its dimension "x" has 3 values but this
  axis has 5"), and reads all 20 values. With an unlimited maximum and extent 7, `v` stays on `y` and `x`,
  as netCDF allows a variable fewer records than its unlimited dimension.

Over every rank 0 to 255 in all 13 dataspaces (3,315 files), each of `c`,
`v`, `x` and `y` is named exactly once among the variables, the arrays left
out and the arrays no map is drawn from, and no listed `v` on `y` and `x`
has a length other than 4 x 5.

`crates/fieldglass/tests/damaged_dataset_header.rs` and
`damaged_dimension_list.rs` also patch the dimension scales for the note on
`v` when one is left out for a damaged dataspace or datatype: `y`'s datatype
at 1456 set to class 12, `x`'s rank at 6281 set to 3, and in
`hdf5_null_dataspace_scale.h5` `x`'s datatype at 1456 set to class 12. h5py
refuses the damaged scale and reads `v` in each.

## Damaged object headers (patched NetCDF-4 and HDF5 fixtures)

No file is committed for #2403. `crates/fieldglass/tests/damaged_object_left_out.rs`
patches committed fixtures in the test, checking the old bytes first, and
recomputes a version-2 header chunk's checksum where the case is not a
checksum failure. The oracle is h5py 3.16.0 (libhdf5 2.0.0), each file
opened in its own process under a 4 GB memory cap
(`systemd-run --user --scope -p MemoryMax=4G -p MemorySwapMax=0`).

- `hdf5_no_userblock_earliest.h5`: `v`'s header version (800) set to 0, its
  first message's size (818) to 255, its continuation's address (872) to
  2^40, and `y`'s header version (1400) to 0. h5py refuses the one object
  ("bad object header version number", "message not aligned", "addr
  overflow") and opens the others. Fieldglass leaves it out as an object
  whose header is damaged, and `c` keeps its decode index and values.
- `hdf5_no_userblock_latest.h5`: `v`'s signature (179), its checksum (187),
  its continuation chunk's signature (715, chunk 715 to 815 re-checksummed)
  and its header version (183, set to 3, chunk 179 to 443 re-checksummed).
  h5py refuses `v` ("bad object header version number", "incorrect metadata
  checksum", "wrong object header chunk signature"). Fieldglass leaves `v`
  out, as unsupported for the version above the newest. With `y`'s header
  version (451, chunk 447 to 711 re-checksummed) set to 3, h5py refuses `y`
  and reads `v`; Fieldglass leaves `y` out as unsupported, and `v`'s note
  says its `DIMENSION_LIST` is in a version Fieldglass doesn't read,
  rather than calling the list damaged.
- A header past the 16 MiB Fieldglass holds of one. A valid file can be this
  large and a damaged size field reads the same, so these cases are left out
  as unsupported, with a reason that ends "The file may be fine, or it may be
  damaged." (#2472). Before #2403 each failed the whole file as too large to
  list; a file under 16 MiB meets the end of the file first, which is why
  the smaller fixtures did not show it.
  - A valid one: `v`'s continuation chunk (136 bytes at 1672) copied to
    the end of the file and followed by 272 NIL messages of 65,528 bytes,
    the continuation message (872) and `v`'s message count (802, 10 to
    282) raised to match, and the superblock's end-of-file address (40)
    moved to the new end: a 17,838,896-byte file. h5py reads `v` whole
    with its 3 attributes. A file h5py writes the same way, with 300
    compact 60 KB attributes in a version-1 header, is about 18 MB, so
    leaving `v` out is a known divergence (ADR-0016 decision 6).
  - Lengths past the cap, in a file padded by 40 MiB of zeros with its
    end-of-file address moved to match (40 in the version-0 superblock;
    28 in the version-3 one, re-checksummed at 44): `v`'s version-1 header
    size (808), its version-2 chunk-0 size (flags at 184 widened to a
    4-byte field at 185), and its version-1 continuation length (880), each
    17 MiB. Fieldglass refuses each before reading the bytes. h5py reads
    them: it refuses `v` for the first two on what it finds ("message not
    aligned", "incorrect metadata checksum"), and for the continuation it
    opens `v` and reads it, with 4 attributes, from whatever bytes lie
    there. An earlier run padded without moving the end-of-file address,
    and h5py refused `v` there only because the length passed that address
    ("actual len exceeds EOA"), which said nothing of the header size.
  - Headers past the cap read across many chunks, from
    `hdf5_v1_symboltable.h5`: the first n of `compressed` (8000), `label`
    (4912), `masked` (7728), `record` (5360) and `scalar_i32` (4640) have
    chunk 0's first NIL message of 40 bytes or more split into a
    continuation and a NIL, and continue over 17 chunks of 16 NILs of
    65,528 bytes plus a continuation to the next, with their message counts
    and the end-of-file address raised to match. h5py reads each whole
    (18 chunks, 17,826,472 header bytes). Each reads about 15 MiB in
    Fieldglass before the cap stops it. With four, all four are left out
    as unsupported. With five (89 MB) the unread headers pass 64 MiB, and
    the file is refused with `ListingMayBeTooLarge`, not as damaged: "The file
    may be fine, or it may be damaged." That models a file h5py writes with
    `libver="earliest"` when 300 attributes of 60 KB are added to each of
    five datasets over 30 sessions.
- `netcdf4_grouped.nc`: `PRODUCT/SUPPORT_DATA`'s signature (10336), or its
  link message's version (10397, set to 0, chunk 10336 to 10523
  re-checksummed). h5py refuses to open the group, or opens it and refuses
  to iterate its links ("bad version number for message"). Fieldglass leaves
  the group out, and nothing in it is listed. With the link version damaged
  and `PRODUCT/scanline`'s address (4875) repointed at the group (chunk 4846
  to 4916 re-checksummed), h5py opens both names as one group and refuses
  its links; Fieldglass leaves both names out. The root group's damage
  (`hdf5_no_userblock_earliest.h5` at 96) still fails the file, as it fails
  h5py's.
- `hdf5_hard_linked_dense_attributes.h5`: the `FRHP` signature (585) or the
  `BTHD` signature (731) of the dense attributes. h5py opens `v` and `w`,
  reads their values and refuses their attributes. Fieldglass leaves both
  names out, by the owner's decision on #2403, as a lost `scale_factor` or
  `_FillValue` would draw wrong values.
- Data layouts in `hdf5_no_userblock_earliest.h5`: `v`'s layout message
  (912) made a NIL message, `c`'s rank (6705) set to 1 or 0 against rank-2
  chunks, `c`'s chunk element size (6851) set to 4 for its 2-byte type, and
  `c`'s dataspace message (6696) made a NIL message. h5py refuses to open
  each ("message type not found", "number of dimensions cannot be zero",
  "stored datatype size in chunk layout does not match"), except rank 1,
  where it opens `c` and grows past the 4 GB cap reading it, and the missing
  dataspace, where it opens `c` and refuses the read. In
  `netcdf4_group_layouts.nc`, `compact_flags`' compact size (24052) set to
  3 of its 4 bytes: h5py refuses it ("size of compact data"). Fieldglass
  leaves each out when the file is listed. Before, a header with a layout
  and no dataspace was taken for a named datatype and not listed at all.
- `x`'s contiguous storage size (6370) set to 32 of its 40 bytes, or `x`
  made 5 x 5 over its 40: h5py reads 5 values, or 25, of which 20 are the
  bytes after `x`'s storage. It ignores the size field. The specification
  gives the field as "the size allocated to store the raw data, in bytes"
  (4.0, IV.A.3.i), so Fieldglass leaves `x` out rather than read past it.
  This is a known divergence (ADR-0016 decision 6). A size of 48, an
  unallocated address with size 0, and `x` made 5 x 1 are read as before.

No file is committed for #2526 either. `tests/hdf5_object_kind.rs` patches
committed fixtures in the test, checking the old bytes first, with each
superblock or header checksum recomputed with `lookup3`. The oracle is h5py
3.16.0 (libhdf5 2.0.0), under the same 4 GB cap.

- `hdf5_sohm.h5` with its root address (36) set to the superblock
  extension's header (48), its extension address (20) set to undefined, and
  the superblock re-checksummed (44). The extension's header holds only the
  shared message table. h5py opens the file, then refuses to open, list or
  visit the root ("unable to determine object type", "not a group").
  Fieldglass refuses the file, naming address 48. Before, it opened as an
  empty file.
- `hdf5_no_userblock_latest.h5` with `v`'s Dataspace (187), Datatype (227),
  Fill Value (251) and Data Layout (257) messages made NIL messages, the
  flags of the two shared ones (230, 254) cleared, and the chunk
  re-checksummed (443). h5py lists `v`, refuses to open it ("unable to
  determine object type") and opens `c`, `x` and `y`; its `visit` fails
  on `v`. Fieldglass leaves `v` out as damaged and lists the rest. Before,
  `v` was taken for an empty group and not mentioned.
- `hdf5_userblock_latest.h5` with its root address (548) set to `v`'s
  header, and `hdf5_committed_datatype_latest.h5` with its root (36) set to
  the named datatype `mytype`, each superblock re-checksummed. h5py opens
  the root as a dataset or a datatype, and `visit` gives nothing (`keys`
  refuses: "not a group"). Fieldglass opens each with nothing listed. The
  root of `hdf5_committed_datatype_latest.h5` set to the dataset
  `committed` reads the same in h5py. With the root at `v` and `v`'s
  Datatype message (512 + 227) made a NIL message, its flags (512 + 230)
  cleared and the chunk re-checksummed (512 + 443), h5py refuses the root
  ("unable to determine object type"): libhdf5 asks a dataset for its
  Datatype message. Fieldglass refuses the file, naming address 179.

The framing sweep: every byte of the object-header framing (prefix,
message headers, continuation messages and chunks) of the root group, `c`,
`v`, `x` and `y` in `hdf5_no_userblock_earliest.h5` and
`hdf5_no_userblock_latest.h5`, each set to 0, 1, 255, its value with bit 0,
4 or 7 flipped, and its value plus or minus 1; in the version-2 file each
case is written once with its checksum stale and once recomputed. Of the
4,588 cases, before #2403 2,601 failed the whole file with no object named
where h5py refused one object. After it, none does:

| h5py | Fieldglass after #2403 | Cases |
| --- | --- | --- |
| opens every object | opens every object | 1,177 |
| refuses one object | leaves the same object out | 2,845 |
| refuses one object | lists every object | 158 |
| refuses one object | leaves another object out | 1 |
| opens every object | leaves one object out as unsupported | 4 |
| fails the file | fails the file | 376 |
| fails the file | lists every object | 27 |

The 158 are checks libhdf5 makes that Fieldglass does not: message flag
combinations, alignment, a v1 header's message count, gaps without NIL
messages, chunk sizes, a filter pipeline message's version, a renamed root
link, and reads or attribute iterations h5py refuses after opening. The 27
are the same checks on the root group. The 4 are an Attribute Info message
version 2 in a version-1 header, which h5py ignores and Fieldglass declines
as a newer version. The 1 is `v`'s continuation (880) moved into `y`'s
header: Fieldglass lists `v`, reading `y`'s bytes as its continuation, and
leaves `y` out for the overlap; h5py refuses `v` and opens `y`. Which of two
headers naming one block is damaged can't be told from the block. The
same holds for a nested group whose links fail part way through: the blocks
its links read before the failure stay claimed, so a later object that
names one of them is the one left out, whichever of the two is damaged.
They are kept rather than released because a released block could be read
again by every later object that names it, and a valid file gives each
block to one owner, so only a file already damaged meets the choice. The
sweep's files have no nested group, so it has no such case. No case
made Fieldglass's own memory grow under an 8 GB cap.

### Headers and storage past this reader's limits (#2489, #2472)

Built in code by `crates/fieldglass/tests/damaged_object_left_out.rs` from
the committed fixtures named; only `hdf5_dense_attribute_scale.h5`, below,
is new. `tools/hdf5_many_chunk_header_oracle.py` rebuilds each in Python and
opens it with h5py 3.16.0 (libhdf5 2.0.0) under a 4 GB memory cap.

- `hdf5_dense_attribute_scale.h5` (7,200 bytes), written by
  `tools/build_hdf5_dense_attribute_scale_fixture.py` with h5py 3.16.0
  (libhdf5 2.0.0), `libver="latest"`: a dimension scale `x` (10, 20, 30, 40)
  with twelve attributes `a00` to `a11`, so its 15 attributes are kept dense
  (fractal heap at 585, name index at 731), and `t(x)` (1, 2, 3, 4), whose
  `DIMENSION_LIST` names `x`. With the name index's node size patched as
  below, h5py reads `x`'s 15 attributes and `t`'s axis as `/x`. Fieldglass
  leaves `x` out as unsupported, and `t`'s note says a dimension it names
  was not read.
- `hdf5_filtered_link_heap.h5` (14,357 bytes), written by
  `tools/build_hdf5_filtered_link_heap_fixture.py` with h5py 3.16.0
  (libhdf5 2.0.0), `libver="latest"`: a group `g` of 40 scalar int32
  datasets `d00` to `d39`, whose creation property list carries deflate
  level 6, set with `H5Pset_deflate` through ctypes since h5py has no such
  option. Its links are dense, in an I/O-filtered fractal heap at 4948 whose
  header holds the filter fields (a 12-byte pipeline), so its checksum is at
  4948 + 166. h5py lists every link and reads each value. Fieldglass lists
  all 40. With byte 4948 + 165, the high byte of the deflate level, set to
  1 and no new checksum, the pipeline still parses, and Fieldglass leaves
  `g` out as damaged for the checksum.

- `many_chunks(5000)`: `hdf5_v1_symboltable.h5` with `compressed`'s
  version-1 header continued over 5,000 chunks of 40 bytes, 211,216 bytes,
  FNV-1a `0x0aac0d19603bd0c1` (the test pins both). h5py reads `compressed`
  whole, shape (8, 8), values 0 to 63, and so it does over 100 chunks.
  Fieldglass follows 4,096 chunks of one header and leaves `compressed` out
  as unsupported; over 100 chunks it lists it with the same values.
- `past_the_bound`: datasets of the same file continued over chunks of
  about 1 MiB, each reading about 15 MiB before it stops: one over 17
  chunks, which h5py reads whole, and one over 15 whose last message
  overruns its chunk, which h5py refuses ("message size exceeds buffer
  end"). The test combines five or six such headers, the damaged one read
  before the bound or after it.
- `v1_messages(65537)`: `compressed`'s version-1 header continued into one
  chunk of 65,537 NIL messages of no body, its two-byte message count
  wrapping to 8, as libhdf5 writes a header of more messages than the count
  states: h5py with `libver="earliest"` writes a dataset of 66,000
  attributes with a count of 472 and reads them all back, since libhdf5
  checks the count only when built with `H5_STRICT_FORMAT_CHECKS`. FNV-1a
  `0x7d5b94fbbe10db79` (the test pins it). h5py reads `compressed` whole.
  Fieldglass leaves it out as unsupported; at 65,000 messages it lists it.
- `v2_messages_past_the_limit`: `hdf5_no_userblock_latest.h5` with `v`'s
  continuation chunk (715, 104 bytes) copied to the end of the file with
  65,537 NIL messages of no body added, chunk 0's continuation moved to it,
  both re-checksummed and the end-of-file address moved. h5py reads `v`
  whole, with its attributes. Fieldglass holds 65,536 messages of one
  header and leaves `v` out as unsupported.
- The version-2 B-tree name index of `hdf5_hard_linked_dense_attributes.h5`
  (header at 731) and `g`'s link index in `hdf5_huge_link_name.h5` (at
  1843), each stating a node size of 1 MiB and a byte for 512, re-checksummed,
  with the file padded by 2 MiB and its end-of-file address moved. h5py reads
  `v` and `w`'s 12 attributes and `g`'s 10 links. Unpadded, h5py refuses
  to iterate them ("addr overflow"), as the root node runs past the end of
  the file, and Fieldglass calls that damage.
- The same node size in `hdf5_hard_linked_dense_attributes.h5` with the
  B-tree header's checksum left stale, and its fractal heap's table width
  (at 695) made 2048 with that header's checksum left stale: h5py refuses
  `v`'s attributes ("incorrect metadata checksum"), and Fieldglass leaves
  `v` and `w` out as damaged, checking each header's checksum before its
  limits.

## Blocks that fail their checksum (`hdf5_damaged_btree_v2_nodes.h5`, `hdf5_damaged_heap_blocks.h5`, `hdf5_damaged_chunk_arrays.h5`, `hdf5_damaged_shared_heap_block.h5`)

Written by `tools/build_hdf5_damaged_block_checksum_fixtures.py` with h5py
3.16.0 (libhdf5 2.0.0), `libver="latest"`, run under a 4 GB memory cap (#2518).
Each file is written whole by h5py, then one field of one block per damaged
object is changed and that block's checksum left as it was. The builder
reopens each file with h5py: it refuses every damaged object with "incorrect
metadata checksum after all read attempts" and reads every control whole.
`crates/fieldglass/tests/hdf5_block_checksums.rs` reads them.

- `hdf5_damaged_btree_v2_nodes.h5` (12,564 bytes): datasets `leaf` (20
  attributes `a00` to `a19` = 1000 + i), `internal` (80, `b00` to `b79` =
  2000 + i) and `control` (21, `c00` to `c20` = 3000 + i), each of four
  int32 values, whose attributes are dense, so each has its own
  attribute-name B-tree. `leaf`'s is one leaf node (`BTLF` at 843); one byte
  of its first record's name hash (862) is changed. `internal`'s root is an
  internal node (`BTIN` at 4608); one byte of its first record's hash (4627)
  is changed. Fieldglass leaves `leaf` and `internal` out as damaged and
  lists `control`'s 21 attributes. Before #2518 it read all three whole.
- `hdf5_damaged_heap_blocks.h5` (11,530 bytes): datasets `direct` (10
  attributes `a00` to `a09` = 1000 + i), `indirect` (60, `b00` to `b59` =
  2000 + i) and `control` (11, `c00` to `c10` = 3000 + i), each with a
  fractal heap whose flags say its direct blocks are checksummed. `direct`'s
  heap is one root direct block (`FHDB` at 10506); `a05`'s value at 10722 is
  changed from 1005 to 7777. `indirect`'s root is an indirect block (`FHIB`
  at 10452); its second entry (10478) is changed from 8404 to the first's
  block, 9428. Fieldglass leaves `direct` and `indirect` out as damaged and
  lists `control`'s 11 attributes. Before #2518 it listed `a05 = 7777`.
- `hdf5_damaged_chunk_arrays.h5` (16,576 bytes): int32 datasets of one
  value per chunk. `fa_header`, `fa_data` and `fa_control` are (2, 4) in
  chunks of (1, 4), indexed by a Fixed Array, values 100 to 107, 0 to 7 and
  600 to 607. `ea_header`, `ea_index` and `ea_data` are (10,) in chunks of
  1 with an unlimited dimension, indexed by an Extensible Array, values
  200 + i, 300 + i and 400 + i; `ea_secondary` and `ea_control` are (400,)
  the same way, values 500 + i and 700 + i. The changes:
  - `fa_header`'s `FAHD` (447): page bits (454) from 10 to 11.
  - `fa_data`'s `FADB` (805): chunk 1's address (827) from 2096 to chunk 0's,
    2080. Before #2518 a read gave `[0, 1, 2, 3, 0, 1, 2, 3]`.
  - `ea_header`'s `EAHD` (1469): the "max index set" statistic (1513) from 10
    to 11.
  - `ea_index`'s `EAIB` (4436): element 1 (4458) from 2188 to element 0's,
    2184.
  - `ea_data`'s first `EADB` (5574), which holds chunks 4 to 19 of which 6
    are written: element 1 (5600) from 2244 to element 0's, 2240.
  - `ea_secondary`'s `EASB` (8471): its first two data-block addresses
    (8489 and 8497, 8525 and 9059) swapped.
  The file lists every dataset. Fieldglass refuses a read of each damaged
  one as `decode`, naming the block whose checksum failed, and reads
  `fa_control` and `ea_control` whole. Before #2518 it read every one, the
  changed fields included.
- `hdf5_damaged_shared_heap_block.h5` (12,178 bytes, #2546): datasets `s00`
  to `s11` of four int32 values, each with one attribute `note`, 40 int32
  values 1000 * i + k. The file's creation property list has one shared
  message index, for attribute messages at a minimum size of 1 byte, set
  through ctypes into the libhdf5 h5py loaded, as for `hdf5_sohm.h5`, so
  every `note` is in the shared message heap. That heap has four
  checksummed direct blocks. `s05`'s value 5000, at 10556 in the block at
  10076, is changed to 7777; that block also holds the notes of `s03`, `s04`
  and `s06`. h5py refuses those four notes ("Unable to synchronously open
  attribute (incorrect metadata checksum after all read attempts)") and
  reads the other eight: libhdf5 checks a direct block when it first loads
  it for an object (`H5HF__man_dblock_protect`). Fieldglass lists all twelve
  datasets, reports the four notes as not read and reads the other eight.
  Before #2546 it checked every block of the heap when it parsed it, and
  reported all twelve notes as not read. Object timestamps are off, but
  libhdf5 still writes them in the superblock extension's header, so a
  rebuild differs in those four timestamps and that header's checksum; the
  other three files rebuild byte for byte.

## Paged chunk-index blocks (`hdf5_paged_fixed_array.h5`, `hdf5_paged_extensible_array.h5`)

Written by `tools/build_hdf5_paged_chunk_array_fixtures.py` with h5py 3.16.0
(libhdf5 2.0.0), `libver="latest"`, under a 4 GB memory cap (#2531). Both
are reproducible byte for byte. libhdf5 stores a Fixed Array data block as
pages once it holds more than 1024 entries, and an Extensible Array data
block named by a secondary block the same way once it holds more than 1024
elements; a dataset cannot change that page size. Each dataset is int32 in
one-element chunks with fill value -1, so a page costs little, and each
leaves at least one page unwritten, whose page-init bit is clear. The builder
reads every dataset back with h5py and checks it against the values below.
`crates/fieldglass-netcdf/tests/hdf5_paged_chunk_arrays.rs` reads them.

- `hdf5_paged_fixed_array.h5` (45,514 bytes): `v`, (30, 70) in chunks of
  (1, 1), 2,100 entries in three pages of 1024, 1024 and 52 (`FADB` at
  4096, bitmap `0xa0`). Chunks 0 to 1023 and 2048 to 2099 hold their linear
  index; page 1 is not written and reads as -1. `f`, (11, 100) the same way
  through the shuffle filter, so each entry carries a size and a filter
  mask: 1,100 entries in pages of 1024 and 76 (`FADB` at 23187, bitmap
  `0x40`). Only page 1 is written, with 10000 plus the linear index.
- `hdf5_paged_extensible_array.h5` (80,114 bytes): `e`, (135156,) with an
  unlimited dimension. With libhdf5's defaults for a dataset, super block 13
  is the first whose data blocks are paged: 64 data blocks of 2048
  elements, two pages each, from element 131,060. Elements 0 to 39,
  131060 + 1024 + [0, 5) and 131060 + 2048 + [0, 5) hold their index; the
  rest read as -1. Its secondary block (`EASB` at 4096) has the bitmap
  `0x60`: data block 0's page 1 and data block 1's page 0, the bits of the
  data blocks packed one after another. `ef`, (133108,) the same way
  through the shuffle filter, through data block 0 of super block 13.
  Elements 0 to 39 and 131060 + 1024 + [0, 5) hold 10000 plus their index
  (`EASB` at 38526, bitmap `0x40`).

Before #2531 Fieldglass listed all four datasets and refused every read
("... is paged, which is not decoded yet").

## A B-tree of large nodes (`hdf5_btree_v2_wide_count.h5`)

Written by `tools/build_hdf5_btree_v2_wide_count_fixture.py` with h5py
3.16.0 (libhdf5 2.0.0), `libver="latest"`, under a 4 GB memory cap, then
patched (#2545). 81,267 bytes, reproducible byte for byte. A group `g` holds
49 scalar int32 datasets `d00` to `d48`, each equal to its index, and 1,000
soft links `s000` to `s999` to `/g/d00`, so its 1,049 links are dense: a
fractal heap and a name-index B-tree (type 5, 11-byte records). libhdf5
writes that tree in 512-byte nodes. The builder reads its records and writes
them into a new depth-2 tree of 4096-byte nodes appended to the file: a root
`BTIN` at 77,171 of one record over two level-1 nodes, each of one record
over two leaves of 260, 261, 262 and 263 records. The old header (`BTHD` at
1,998) is rewritten in place to point at it, and the superblock's
end-of-file address is moved to the new end. The old nodes are left,
unreferenced.

A 4096-byte leaf holds 371 records, so libhdf5 stores every child record
count in 2 bytes (`max_nrec_size`, from the leaf maximum: `H5B2__hdr_init`,
`H5B2_INT_POINTER_SIZE`). Sized per level, the root's counts of its level-1
children would be 1 byte, since a level-1 node holds at most 194. h5py lists
all 1,049 links in name order, looks each up by name and reads every
dataset. The builder also writes the per-level layout in memory, and h5py
refuses it ("incorrect metadata checksum after all read attempts").
Fieldglass lists the 49 datasets with their values
(`tests/hdf5_btree_v2_record_widths.rs`). Before #2545 it listed none of
them.

**Spec reading.** The HDF5 File Format Specification's "Number of Records in
Child Node" says the width is "determined by the maximum possible number of
records able to be stored in the child node", and later "the least number
of bytes required to encode the maximum number of records in a child node
value for the child nodes below this level". The first reads per child
level; the second covers every level below, whose largest is the leaf.
libhdf5, the format's reference writer, takes the leaf maximum and
refuses a tree written per level, so Fieldglass follows it. The two readings
agree unless a leaf holds 256 or more records, which libhdf5's fixed node
sizes (512, and 2048 for chunk indexes) never allow.

## Damaged superblocks (patched NetCDF-4 and HDF5 fixtures)

No file is committed for #2462. `crates/fieldglass/tests/hdf5_superblock_damage.rs`
changes one byte of a committed fixture in the test, checking the old byte
first. The oracle is h5py 3.16.0 (libhdf5 2.0.0) under the same 4 GB cap,
and it refuses to open every case.

- Size of offsets or lengths. `hdf5_no_userblock_earliest.h5` (version 0)
  with the size of offsets (13) set to 3 or 1, or the size of lengths (14)
  to 5; `hdf5_btree_k_sb1.h5` (version 1) with the size of lengths set to 6
  or the size of offsets to 7; `netcdf4_grouped.nc` (version 2) and
  `hdf5_no_userblock_latest.h5` (version 3) with the size of offsets (9)
  set to 3 and 6. h5py: "bad byte number in an address" or "bad byte number
  for object size". The specification lists no sizes; libhdf5 takes 2, 4,
  8, 16 and 32 (`H5F__superblock_prefix_decode`) and so does Fieldglass,
  which reads the first three and reports the other two as unsupported. A
  version-2 or -3 superblock at 16 or 32 is refused as unsupported before its
  checksum is checked: the checksum follows four addresses of that size, past
  the 76 bytes the probe reads, and no address of that width is read anyway,
  so the file is refused either way.
- Checksum. `netcdf4_grouped.nc` with the size of lengths (10) set to 1,
  which is the case #2462 was found with, and with the low bit of its
  end-of-file (28) or root group (36) address flipped;
  `hdf5_no_userblock_latest.h5` with its consistency flags (11) set to 4 or
  the low bit of its extension (20) or end-of-file address or its checksum
  (44) flipped; `hdf5_userblock_latest.h5` with the end-of-file address
  flipped after its 512-byte userblock. h5py: "incorrect metadata checksum
  after all read attempts", except the size of lengths 1, which libhdf5
  refuses for its value before it checks the checksum. Fieldglass checks the
  checksum first whenever the size of offsets locates it, so that case is
  refused as a checksum failure. Before #2462 it opened with all seven
  datasets left out, and the others opened whole or failed on an object
  header the damaged address pointed to.
- Sizes other than 8. `hdf5_sizes_v3_o4_l4.h5` and `hdf5_sizes_v3_o2_l2.h5`
  (below) put the checksum at byte 28 and byte 20, where every other
  version-2 or -3 fixture has it at 44. Each opens whole, and the low bit of
  its last address byte or first checksum byte flipped fails it. h5py:
  "incorrect metadata checksum after all read attempts".
- Group B-tree K. `hdf5_empty_earliest.h5` (below) and `hdf5_btree_k_sb1.h5`
  with Group Leaf Node K (16) or Group Internal Node K (18) set to 0. The
  specification says each "must be greater than zero". h5py: "bad symbol
  table leaf node 1/2 rank", "bad 1/2 rank for btree internal nodes". Before
  #2462 the empty file opened, as it has no symbol-table node for a zero K to
  refuse, and `hdf5_btree_k_sb1.h5` failed on its first node. A zero Indexed
  Storage Internal Node K, which libhdf5 takes, still fails only at a chunk
  B-tree node.
- Superblock extension. `hdf5_btree_k_sb2.h5` and `hdf5_sohm.h5` with the
  low bit of byte 80 flipped, inside the version-2 header of the extension
  at 48. h5py: "incorrect metadata checksum after all read attempts".
  Fieldglass already failed these, on the header's own checksum.

Every committed `.h5` and `.nc` file opens through `Session::open` with the
same variables, left-out entries and errors as before the change.

## Version-3 superblocks at small sizes, and an empty earliest-format file (`hdf5_sizes_v3_o4_l4.h5`, `hdf5_sizes_v3_o2_l2.h5`, `hdf5_empty_earliest.h5`)

Three files for #2462, built by `tools/build_hdf5_v3_size_fixtures.py` with
h5py 3.16.0 (libhdf5 2.0.0), reproducible byte for byte (object times are not
tracked). The two size files use `set_libver_bounds(LATEST, LATEST)`, which
writes a version-3 superblock, and `fcpl.set_sizes` (4, 4) and (2, 2), so
the superblock's checksum is at byte 28 and byte 20. The builder checks the
version byte, the sizes, and that the stored checksum is the lookup3 hash of
the bytes before it. Each holds a contiguous `f4` dataset `v` (2 x 3, with a
`units` attribute) and a nested group `g` holding `inner` (`i2`, 2 x 2), and
each `.oracle.json` records what h5py reads. `hdf5_empty_earliest.h5` is an
empty file in the earliest format (`set_libver_bounds(EARLIEST, V18)`,
superblock version 0, the default Group Leaf Node K 4 and Group Internal
Node K 16); the superblock damage test sets each K to 0.

## Coordinate variables of two dimensions (`netcdf4_multidim_coordinate.nc`)

Built for #2412 by `tools/build_netcdf4_multidim_coordinate_fixture.py` (run
from the repo root) with netCDF4-python 1.7.4 (netCDF-C 4.9.3, libhdf5
1.14.6), reproducible byte for byte. netCDF-C writes a coordinate variable
of more than one dimension as an HDF5 dimension scale of that rank with a
`_Netcdf4Coordinates` attribute: here `char time(time, strlen)` (3 x 4) and
`float lat(lat, nv)` (3 x 2), with `x(x)` (5), `v(time, lat, x)` and
`w(lat, x)`. netCDF4-python reads the dimensions as `time` 3, `strlen` 4,
`lat` 3, `nv` 2 and `x` 5, `time` as 3 x 4, `lat` as 3 x 2, `v` as 3 x 3 x 5
and `w` as 3 x 5. Fieldglass takes each dimension as its scale's first axis,
names a coordinate's other axes from its `_Netcdf4Coordinates`, and reads
every variable (`crates/fieldglass/tests/dataspace_rank_and_dimensions.rs`).
Before #2412 it described `time` and `lat` with one axis each, and a read
of `v` or `w` failed with "the variable has 2 dimensions, and the region
states 1".

`netcdf4_multidim_coordinate_unnamed.nc` is the same file, written by the
same script, with h5py 3.16.0 rewriting two `_Netcdf4Coordinates`: `lat`'s
to `[2, 9]` (no dimension has dimid 9) and `time`'s to `[0, 3]` (dimid 3 is
`nv`, of length 2, on an axis of 4). netCDF4-python fails to open it.
Fieldglass puts the second axis of each on an anonymous dimension and reads
the rest as before.

`netcdf4_multidim_coordinate_dupdimid.nc`, from the same script, holds
`lat(lat, nv)` and `u(lat, nb)`, where `nv` and `nb` both have length 2;
h5py 3.16.0 then sets `nb`'s `_Netcdf4Dimid` to `nv`'s, 1. netCDF4-python
fails to open it. Fieldglass names neither dimension for `lat`'s second
axis, which is anonymous, and reads `u` on `lat` and `nb` from its
`DIMENSION_LIST`. The synthetic data is the project's own.

## Variables longer than their unlimited dimension's coordinate (`netcdf4_unlimited_longer_variable.nc`, `netcdf4_unlimited_scale_extents.nc`)

Built for #2433 by `tools/build_netcdf4_unlimited_dimension_fixture.py` (run
from the repo root) with netCDF4-python 1.7.4 (netCDF-C 4.9.3, libhdf5
1.14.6), reproducible byte for byte. netCDF-C extends each dataset on an
unlimited dimension only as far as it is written, so the datasets on one
record axis have different extents. Here `time` is unlimited, and its
coordinate `time(time)` (`hours since 2000-01-01 00:00:00`) holds 2 records,
`a(time, y, x)` 3 (`_FillValue` -999), `b(time, y, x)` 5, `c(time, y, x)` 3
(no `_FillValue`), `nf(time)` 1 (a `short` made with `fill_value=False`) and
`d(y, time)` 4 (`_FillValue` -1), with `y` 2 and `x` 3. `rec` is a second
unlimited dimension with no coordinate: its scale holds 0 records, `r(rec)`
1 and `g/s(rec)`, in a nested group, 4.

netCDF4-python, with `set_auto_mask(False)`, reads `time` as 5 and `rec` as
4, and every variable at that length (`nc4_find_dim_len`, the largest extent
of the variables on the dimension; a pure dimension's scale is not counted).
Past its own records each reads as its fill value (`nc4_get_fill_value`):
the HDF5 Fill Value message when it defines one, else netCDF's default fill
for the type. So `a`'s records 4 and 5 are -999, `c`'s and `r`'s are
9.96921e+36, `nf`'s are -32767 (not HDF5's 0), and `time`'s records 3 to
5 are 9.969209968386869e+36. Two cases checked with
h5py 3.16.0 on copies: with `a`'s `_FillValue` attribute rewritten to -5,
netCDF-C still reads -999 past its records, the Fill Value message; with the
`rec` scale resized to 7, netCDF-C still reads `rec` as 4.

**Known divergence: `d(y, time)`, the record axis last.** `d` holds 4
records of each of its 2 rows, 300 to 303 and 304 to 307, and its fifth
column is past its records. netCDF4-python 1.7.4 on netCDF-C 4.9.3, with
`set_auto_mask(False)`, reads one row at a time correctly (`d[0, :]` is
`[300, 301, 302, 303, -1]`, `d[1, :]` is `[304, 305, 306, 307, -1]`), but
reads more than one row wrongly: `d[:, :]` is
`[[300, 301, 302, 303, 304], [305, 306, 307, -1, -1]]` and `d[:, 3:5]` is
`[[303, 307], [-1, -1]]`. `NC4_get_vars` reads the part the dataset holds
and then fills the rest of the buffer in one block from its end, which
lays the values out right only when the unlimited axis comes first.
Fieldglass places each value at its own index, so `d` reads as
`[[300, 301, 302, 303, -1], [304, 305, 306, 307, -1]]`, which agrees with
netCDF-C's one-row reads and with the file. Where the two disagree,
Fieldglass is the one that is right.

`netcdf4_unlimited_scale_extents.nc`, from the same script, holds those
two cases of a scale's own extent. `rec` has no coordinate; `r(rec)` holds 1
record, `s(rec)` 4, and h5py 3.16.0 then resizes the `rec` scale to 7.
`stn` is unlimited with a string coordinate `stn(stn)` of 3 records
(`A`, `BB`, `CCC`) and `v(stn)` of 1 (`_FillValue` -1). netCDF4-python reads
`rec` as 4 and `stn` as 3, `r` as 1 then three default fills, and `v` as 5,
-1, -1: the string coordinate counts as a variable on `stn`, and the pure
dimension's scale does not count. `m(stn)` is made with `fill_value` -999
and `missing_value` -999 and holds 1 record, 7; h5py then rewrites its
`_FillValue` attribute to -5, leaving the Fill Value message at -999.
netCDF4-python reads `m` as 7, -999, -999: past its record it is the Fill
Value message, which is `missing_value` and not `_FillValue`, so masking
it there takes both attributes.

Fieldglass follows both rules
(`crates/fieldglass/tests/unlimited_dimension_length.rs`), and masks the
fill as it masks any value, by `_FillValue` and `missing_value`. Before
#2433 it listed `time` as 2 and `rec` as 0, so records past them could not
be read. The synthetic data is the project's own.

## Variables left out for their type on an unlimited dimension (`netcdf4_unlimited_left_out_variable.nc`, `netcdf4_unlimited_left_out_unread_list.nc`, `netcdf4_unlimited_left_out_nofill.nc`)

Built for #2491 by `tools/build_netcdf4_unlimited_left_out_fixture.py` (run
from the repo root) with netCDF4-python 1.7.4 (netCDF-C 4.9.3, libhdf5
1.14.6) and h5py 3.16.0. netCDF-C stamps the times on each committed
datatype it writes, so the script sets them to 0 and writes the header's
checksum again, and the files are then reproducible byte for byte.

In `netcdf4_unlimited_left_out_variable.nc` every unlimited dimension has a
`float` field over `x` (2), with `_FillValue` -999, and variables Fieldglass
leaves out for their type. The dimensions and what is on them:

| dimension | field's records | left out, with records | netCDF-C |
| --- | --- | --- | --- |
| `t` | `field` 4 | compound `cv` 7, string `names` 6 | 7 |
| `u` | `on_u` 2 | enum `e` 5 | 5 |
| `w` | `on_w` 2 | vlen of `int` `vl` 6 | 6 |
| `o` | `on_o` 2 | opaque `op` 3 (made by h5py) | 3 |
| `r` | `on_r` 2 | reference `ref`, array `arr` and bit field `bits`, 9 each (made by h5py) | 2 |
| `n` | `on_n` 2 | compound `g/cn` 4, in a nested group | 4 |
| `q` | `on_q` 2 | string coordinate `stn(stn, q)` 5, `stn` fixed at 2 | 5 |
| `s` | `on_s` 2 | vlen of a compound `vc`, compound with a compound member `nest`, compound with an enum member `ce`, compound with a vlen member `cvl` and vlen of an enum `ve`, 6 each (made by h5py, no part committed) | 2 |
| `p` | `on_p` 2 | vlen of the committed compound `pair`, `vp` 8 (made by h5py) | 8 |
| `m` | `on_m` 2 | compound with a member of the committed vlen `ragged`, `cr` 3 (made by h5py) | 3 |
| `k` | `on_k` 2 | vlen `vk` 6 of the packed `{a: i1, b: f4}`, which netCDF4-python committed aligned as `packed` (made by h5py) | 6 |
| `be` | `on_be` 2 | vlen `vbe` 6 of `pair` in big-endian order (made by h5py) | 6 |
| `ro` | `on_ro` 2 | vlen `vro` 6 of `pair` with its members stored `b`, `a` (made by h5py) | 2 |
| `h` | `on_h` 2 | vlen `vh` 6 of `{a: f2, b: i4}` (made by h5py) | 2 |

The last column is what netCDF4-python reads of each dimension's length
(`nc4_find_dim_len`, which counts every variable netCDF-C reads). netCDF-C
skips a dataset whose type it has no netCDF type for, so the three on `r`
do not count. netCDF4-python skips `op` with "unsupported datatype", but
netCDF-C has read it: `o` is still 3. Separate probes with h5py-made datasets
of each kind found the same classes read (fixed-point of any size, such as
24 bits, floating-point with a non-IEEE layout, strings, opaque, compound,
enum, vlen) and skipped (reference, array, bit field, a vlen of references,
a compound with a reference member). A dataset of the time class makes
netCDF-C refuse the whole file ("HDF error").

The parts of a type are the subject of the rows from `s` on. netCDF-C
(`libhdf5/hdf5open.c`, `read_type`) resolves a compound member, a vlen base
or an array base through `get_netcdf_type`, which takes a number or a
string, or a type it has already read: in practice a committed datatype,
found by `nc4_rec_find_hdf_type` (`libhdf5/hdf5internal.c`) with `H5Tequal`
on the native types of both (`H5Tget_native_type`). A part of a
user-defined type that equals no committed datatype fails, and netCDF-C
skips the dataset, so the five on `s` do not count, while `vp` and `cr`,
whose parts equal `pair` and `ragged`, do. The native type keeps a
compound's member names, their order and their types' native forms, and
drops byte order, member offsets and the compound's size. So `vk`, whose
base is packed where the committed `packed` is aligned, and `vbe`, whose
base is big-endian, count, and `vro`, whose members are in another order,
does not, nor does `vh`: libhdf5 1.14.6, built with `_Float16` as the
oracle's is, makes a 2-byte float native half precision, not `float`.
Fieldglass compares the same native forms (`datatype::committed_type`), at
the sizes of the oracle's machine (x86_64, 64-bit `long`, 16-byte `long
double`). Two native rules are kept beyond what the probes show: an
integer wider than 64 bits is `long long`, as `H5T__get_native_integer`
falls back to it, and an enum's values are read from their base's bit
offset and precision. The stored forms differ beyond that, too:
libhdf5 wrote `pair` in datatype message version 3, and h5py's copy of it
inside `vp` in version 1. Every number in the last column is netCDF-C
4.9.3's, through netCDF4-python, on this file; the `k`, `be` and `ro` cases
follow probes a reviewer made with h5py (a packed and an aligned compound
each way, each byte order against the other, an 8-byte against a 4-byte
member, a 12-byte compound, and the reordered members), which netCDF-C
read the same way. netCDF4-python cannot itself
write a vlen of a compound ("unsupported datatype specified for VLEN"), so
`vp` stands in for one written through netCDF-C's C API. One rule is not
followed: netCDF-C reads a file's committed datatypes in order, so one
whose part is a committed datatype it has not read yet is not known, and a
dataset of it is skipped. Fieldglass counts every committed datatype whose
parts it reads, in any order. netCDF-C writes a type's parts before the
type, so a file it wrote does not meet this.

`netcdf4_unlimited_left_out_unread_list.nc` holds `t`, unlimited with no
coordinate, with `field(t, x)` of 2 records, and four compounds of 9 records
whose `DIMENSION_LIST` h5py rewrites: `not_a_list` (an `int` attribute in
its place), `itself` (a list naming the dataset itself, which is no
dimension scale), `too_many` (three axes, each naming `t`, on a dataset of
one) and `on_fixed` (one axis naming `x`, of 2, on a dataset of 9). Beside
them h5py adds `wide(t, x)`, a compound of 8 by 3 attached to `t` and `x`
with no `_Netcdf4Coordinates`, its second axis 3 long where `x` is 2.
Fieldglass counts none of the five, so `t` is 2, as a listed variable with
such a list is kept on anonymous axes (#1695, #2412). netCDF-C 4.9.3
crashes on the file. Read alone, each in a file of its own that the script
builds and then deletes, `not_a_list` crashes it with a segmentation fault
and `too_many` with "double free or corruption". `itself` and `on_fixed` it
reads as 9 records of `t`, from the `_Netcdf4Coordinates` attribute it
wrote beside the list, and `wide`, which has none, as 8 records of `t`
from its list, giving it the shape (8, 2). netCDF-C checks no axis against
the length of the dimension it names. That is a known divergence:
Fieldglass names a variable's dimensions by its list of dimension scales,
which is how the NetCDF-4 format records them, and counts a variable only
on axes as long as their dimensions, for a listed variable as for one left
out.

`netcdf4_unlimited_left_out_nofill.nc` holds `t`, unlimited, with a
coordinate `t(t)` of 4 records, `nofill(t, x)` of 4 records over `x` (2)
written with `fill_value=False` (netCDF-C's `NC_NOFILL`), and a compound
`cv(t)` of 7, which only the left-out count makes `t` 7 long. netCDF-C
reads `t` as 7, and netCDF4-python masks records 4 to 6 of both `t` and
`nofill`: past a variable's extent there is no data, whatever its fill
mode, so the default fill (9.97e36) is not shown (#2496). Fieldglass masks
them too, so `t` has a hole and its axis is shown by index.

Fieldglass follows these rules in
`crates/fieldglass/tests/unlimited_left_out_variable.rs`. Before #2491 it
listed every dimension of the first file as its field's length. The
synthetic data is the project's own.

## netCDF's default fill (`netcdf_default_fill_cdf5.nc`, `netcdf4_default_fill.nc`, `h5py_default_fill.h5`)

Built for #2496 by `tools/build_netcdf_default_fill_fixture.py` (run from the
repo root) with netCDF4-python 1.7.4 (netCDF-C 4.9.3, libhdf5 1.14.6) and
h5py 3.16.0, reproducible byte for byte. Every variable is on `x` (4 cells)
and holds its type's default fill (`NC_FILL_*`) where the list below says.
The data is written as stored, with auto mask-and-scale off.

- `f`, `d` (cells 0 and 1), `s`, `i`, `us`, `ui`, `i64`, `u64` (cell 0): no
  `_FillValue`. `s` holds -32768 in cell 2, one past the short fill.
- `b`, `ub`: byte -127 and ubyte 255 in cell 0, no `_FillValue`.
- `sp`: a short with `scale_factor` 0.5 and `add_offset` 10, stored
  `-32767, 2, 4, 6`.
- `fa`: `_FillValue` -999 in cell 0, and the default float fill in cell 1.
- `i64n`: int64 `-9223372036854775808, -9223372036854775807,
  -9223372036854775806, 5`, the last of the three being `NC_FILL_INT64`;
  `u64n`: uint64 `18446744073709551615, 18446744073709551614,
  18446744073709551613, 5`, the second being `NC_FILL_UINT64`; `i64f`:
  `i64n`'s values with `_FillValue` -9223372036854775807. Widened to `f64`,
  each variable's first three are one number. `i64m`: `i64n`'s values
  with a two-valued `missing_value`, -9223372036854775807 and 5, and no
  `_FillValue`; `u64f`: `u64n`'s values with `_FillValue`
  18446744073709551615.
- `mv`: `missing_value` -5 in cell 0, the default float fill in cell 1, no
  `_FillValue`.
- Classic CDF-5 only: `rw(t)` written for 4 records and `rv(t)` for 2, on an
  unlimited `t`, so `rv`'s records 3 and 4 are the fill netCDF-C writes.
- NetCDF-4 only: `uw`, chunked by 2 with its second chunk never written;
  and `nf` (float), `nfs` (short) and `nfb` (byte), made with
  `fill_value=False` (`NC_NOFILL`, which netCDF-C writes as
  `H5D_FILL_TIME_NEVER` with no fill value defined), holding the default
  fill (-127 for `nfb`) in cell 0. On an unlimited `t`, `gw(t)` written
  for 4 records and `g/a(t)`, in a group `g`, for 2.
- `h5py_default_fill.h5`, plain HDF5: `hf` (float32) and `hb` (int8) with
  the default fill in cell 0 and no HDF5 fill value, and `hfill` (float32),
  whose HDF5 fill value is 7, holding the default float fill in cell 0 and
  7 in cell 1. Then four with a `_FillValue` attribute of another type
  than the dataset, which netCDF-C refuses to write and h5py writes:
  `fhalf` (int64, `_FillValue` float64 0.5, the int64 default fill in cell
  2), `fneg` (uint64, `_FillValue` int64 -1, the uint64 default fill in
  cell 1), `shalf` (int16, `_FillValue` float64 0.5, -32767 in cell 1) and
  `fi32` (int64, `_FillValue` int32 -7 in cell 0, the int64 default fill in
  cell 1), and the float32 `ftiny`, `fpoint` and `fexact` described below.

`ncdump` (netCDF-C 4.9.2, Ubuntu's `netcdf-bin`) prints, `_` being a cell it
reads as missing:

```
classic and NetCDF-4 alike:
 f = _, _, 2, 3 ;           d = _, _, 2, 3 ;
 s = _, 2, -32768, 3 ;      i = _, 1, 2, 3 ;
 b = -127, 1, 2, 3 ;        ub = 255, 1, 2, 3 ;
 us = _, 1, 2, 3 ;          ui = _, 1, 2, 3 ;
 i64 = _, 1, 2, 3 ;         u64 = _, 1, 2, 3 ;
 sp = _, 2, 4, 6 ;          fa = _, 9.96921e+36, 1, 2 ;
 mv = -5, _, 1, 2 ;
 i64n = -9223372036854775808, -9223372036854775807, _, 5 ;
 u64n = 18446744073709551615, _, 18446744073709551613, 5 ;
 i64f = -9223372036854775808, _, -9223372036854775806, 5 ;
 i64m = -9223372036854775808, -9223372036854775807, _, 5 ;
 u64f = _, 18446744073709551614, 18446744073709551613, 5 ;
classic:   rw = 1, 2, 3, 4 ;  rv = 5, 6, _, _ ;
NetCDF-4:  uw = 1, 2, _, _ ;  nf = _, 1, 2, 3 ;  nfs = _, 1, 2, 3 ;
           nfb = -127, 1, 2, 3 ;  gw = 1, 2, 3, 4 ;  g/a = 5, 6, _, _ ;
h5py:      hb = -127, 1, 2, 3 ;  hf = _, 1, 2, 3 ;  hfill = _, 7, 2, 3 ;
           fhalf = 0, 1, _, 5 ;  fneg = 18446744073709551615, _, 3, 5 ;
           shalf = 0, _, 2, 3 ;  fi32 = -7, _, 2, 5 ;
```

(`ncdump` does not mask `missing_value`, so `mv`'s -5 is printed.)
netCDF4-python 1.7.4 with auto-mask on agrees on every cell but the bytes:
it masks `mv`'s -5 too, unpacks `sp` to `--, 11, 12, 13`, and reads `b` and
`ub`, in both files, as `--, 1, 2, 3`. It masks every entry of `i64m`'s
`missing_value`, `-9223372036854775808, --, --, --`, and reads `fi32` as
`--, -9223372036854775806, 2, 5`: the int32 -7 is an int64, so it uses it as
the fill, where `ncdump` uses only a `_FillValue` of the variable's own type
and masks the default. Fieldglass follows netCDF4-python there. Both tools
mask only the one 64-bit value that is the fill, so Fieldglass compares a
64-bit integer variable's elements with its sentinels as integers, not as
`f64`, in the raw read and the physical one. Both use no `_FillValue` that
is not a value of the variable's type (netCDF4-python warns that it "cannot
be safely cast"), and mask the default fill instead (`fhalf`, `fneg`,
`shalf`), and so does Fieldglass.

The h5py file also holds three float32 datasets with a float64 `_FillValue`,
each with the default float fill in cell 0: `ftiny` (1e-46, which is 0 once
narrowed, with 0 in cell 1), `fpoint` (1.1, which narrows to another number,
with the float32 1.1 in cell 1) and `fexact` (1.5, a float32, in cell 1).
netCDF4-python 1.7.4 reads `ftiny` as `--, 0, 1, 2`, `fpoint` as
`--, 1.100000023841858, 2, 3` and `fexact` as `9.969209968386869e+36, --, 2, 3`:
the first two fills are not used and the default is masked; the third is
used. Fieldglass reads `ftiny` and `fexact` the same way. It reads `fpoint`
as `9.969209968386869e+36, --, 2, 3`: the CF conventions give a `_FillValue`
the type of its variable, so a float64 1.1 on a float32 is read as the
nearest float32 and used, and reported as repaired (#2700; the section on
`netcdf4_narrowed_sentinel.nc` has the evidence). 1e-46 rounds to zero, so
`ftiny`'s is still not used.

**Known divergence: netCDF4-python 1.7.4 masks a byte's default fill
when filling is on (fixed in 1.7.6).** 1.7.4 masks -127 in `b` and 255 in
`ub`, and keeps -127 in `nfb` and `hb`, whose fill is off: its rule skips
the default only for a one-byte type with no fill. netCDF4-python 1.7.6
(2026-12-18) masks no byte default in either case
(Unidata/netcdf4-python#1545, fixed by PR #1546). The fixtures and these
readings stay on 1.7.4. `ncdump` never assumes a default fill for a
byte or ubyte, and the netCDF attribute conventions say "If the data type
is byte and _FillValue is not explicitly defined, then the valid range
should include all possible values"
(https://docs.unidata.ucar.edu/netcdf-c/current/attribute_conventions.html).
Fieldglass follows the conventions and `ncdump`, and keeps every byte value
(`crates/fieldglass/tests/default_fill_mask.rs`).

The evidence, checked for #2562 against the GitHub tags netCDF-C v4.9.2
and netCDF4-python v1.7.4rel and v1.7.6rel:

- `NC_FILL_BYTE` is `((signed char)-127)` and `NC_FILL_UBYTE` 255
  (`include/netcdf.h` lines 67 and 73). That is the value the library
  writes into cells never written. `nc_get_var` returns the stored values
  and masks nothing, so a reader decides what is missing.
- The attribute conventions (`docs/attribute_conventions.md`, NUG Appendix
  A) say on `_FillValue` that "use of the default fill value for data type
  byte is not recommended" (line 28), and on `valid_range` that "If the
  data type is byte and _FillValue is not explicitly defined, then the
  valid range should include all possible values" (line 68). CF §2.5.1
  (`ch02.adoc` on the cf-conventions main branch) points to the NUG for
  the default fill and adds no byte rule.
- `ncdump`'s `get_fill_info` (`ncdump/ncdump.c` lines 1513 to 1518 and 1534
  to 1539) sets no fill for `NC_BYTE` or `NC_UBYTE` with no `_FillValue`:
  "don't do default fill-values for bytes, too risky". netCDF-C's known
  problems page (`docs/known_problems.md` line 539) says "There should be
  no default fill values when reading any byte type, signed or unsigned".
- netCDF4-python 1.7.4's `_toma` (`src/netCDF4/_netCDF4.pyx` lines 5279
  to 5292) quotes both of those sentences and tests
  `no_fill != 1 or self.dtype.str[1:] not in ['u1','i1']`. The `no_fill`
  term masks a wider type's default even with fill off (netcdf4-python
  #972); with fill on it masks a byte's too. Its Changelog for 1.7.6 says
  this was broken in 1.5.3. In v1.7.6rel the test is
  `self.dtype.str[1:] not in ['u1','i1']` (line 5371), so no byte default
  is masked.

So the spec is the conventions, `ncdump` agrees with it, and so does
netCDF4-python from 1.7.6; 1.7.4 does not. The same holds for a
NETCDF3_CLASSIC file and for a byte whose `_Unsigned` is not `true` or
`True`, which both tools read as signed: `bfalse` and `bTRUE` in `netcdf_unsigned_classic.nc` and
`netcdf4_unsigned.nc` (`crates/fieldglass/tests/unsigned_netcdf.rs`).

**Filling off.** netCDF-C records `NC_NOFILL` in a NetCDF-4 file as a
dataset with no fill value defined, and reads any such dataset, an h5py one
included, as `no_fill`. Neither `ncdump` nor netCDF4-python lets that stop
the default fill being masked in a type wider than a byte (`nf`, `nfs`,
`hf`), and a classic file does not record the fill mode at all. So
Fieldglass masks the default fill whatever the fill mode. An HDF5 fill value
with no `_FillValue` attribute (`hfill`'s 7) is data in both tools, and in
Fieldglass.

Not covered, in Fieldglass or in either tool: the conventions' rule that a
generic reader with no `valid_range` takes the fill as a bound (`s`'s
-32768 is data in all three).

## `_Unsigned` (`netcdf_unsigned_classic.nc`, `netcdf4_unsigned.nc`)

Built for #2550 by `tools/build_netcdf_unsigned_fixture.py` (run from the
repo root) with netCDF4-python 1.7.4 (netCDF-C 4.9.3, libhdf5 1.14.6) and
h5py 3.16.0, reproducible byte for byte. Every variable is on `x` (4 cells)
and states `_Unsigned = "true"` unless the list says otherwise. The data is
written as stored, with auto mask-and-scale off. `netcdf_unsigned_classic.nc`
is NETCDF3_CLASSIC; `netcdf4_unsigned.nc` is NetCDF-4 and adds the int64
variables `lu`, `lf`, `lvmax` and `lvr`, and two datasets h5py writes into it afterwards, `hv` (whose
`_Unsigned` is a variable-length string, as h5py writes a `str`) and `hf`
(an `int` `_FillValue` of 65535 on a `short`, which netCDF-C will not
write). Both files also hold `t(lat, lon)`, a float grid whose `lat` and
`lon` coordinates are `_Unsigned` shorts with `scale_factor` 0.001, stored
as -30536, -30535 and -25536 to -25534, and `g(lat, lon)`, an `_Unsigned`
short with `valid_range` 1 and -3, stored as -2, -3, 1, 2, -32767 and 5,
and `c(y2, x2)`, a float on 2-D `_Unsigned` coordinates `lat2` and `lon2`
(`scale_factor` 0.001), stored from -30536 and -25536 up.

netCDF4-python 1.7.4 with auto mask-and-scale on reads, `--` being a masked
cell, beside the stored values (1.7.6 reads some rows differently; see the
list after the table, #2612):

```
var     read as  netCDF4-python                          stored
su      uint16   [32769, 1, 2, 3]                        [-32767, 1, 2, 3]
sneg    uint16   [65535, 65534, 1, 2]                    [-1, -2, 1, 2]
bu      uint8    [129, 255, 1, 2]                        [-127, -1, 1, 2]
iu      uint32   [2147483649, 4294967295, 1, 2]          [-2147483647, -1, 1, 2]
sf      uint16   [--, 32769, 1, 2]                       [-1, -32767, 1, 2]       _FillValue -1
bf      uint8    [--, 129, 1, 2]                         [-1, -127, 1, 2]         _FillValue -1
smv     uint16   [--, 32769, 1, 2]                       [-2, -32767, 1, 2]       missing_value -2
svr     uint16   [--, 65533, 1, 2]                       [-2, -3, 1, 2]           valid_range 1, -3
svmin   uint16   [65534, 65533, --, 2]                   [-2, -3, 1, 2]           valid_min 2
svmax   uint16   [--, 65533, 1, 2]                       [-2, -3, 1, 2]           valid_max -3
ssc     float32  [32777.5, 16394.5, 10.5, 11.0]          [-1, -32767, 1, 2]       scale 0.5, offset 10
sfalse  int16    [--, 1, 2, 3]                           [-32767, 1, 2, 3]        _Unsigned "false"
sTRUE   int16    [--, 1, 2, 3]                           [-32767, 1, 2, 3]        _Unsigned "TRUE"
bfalse  int8     [--, 1, 2, 3]                           [-127, 1, 2, 3]          _Unsigned "false"
bTRUE   int8     [--, 1, 2, 3]                           [-127, 1, 2, 3]          _Unsigned "TRUE"
mvu     uint16   [65534, 1, 2, 3]                        [-2, 1, 2, 3]            missing_value int 65534
NetCDF-4 only:
lu      uint64   [9223372036854775810, 18446744073709551615, 18446744073709551614, 2]
                                                         [-9223372036854775806, -1, -2, 2]
lf      uint64   [--, 9223372036854775810, 18446744073709551615, 2]
                                                         [-2, -9223372036854775806, -1, 2]  _FillValue -2
lvmax   uint64   [--, --, 18446744073709551613, 2]       [-1, -2, -3, 2]          valid_max -3
lvr     uint64   [--, 1, 18446744073709551613, --]       [0, 1, -3, -2]           valid_range 1, -3
hv      uint16   [32769, 1, 2, 3]                        [-32767, 1, 2, 3]
hf      uint16   [65535, 32769, 1, 2]                    [-1, -32767, 1, 2]       _FillValue int 65535
Both files:
lat     float32  [35.0, 35.00100326538086]
lon     float32  [40.0, 40.00100326538086, 40.00200271606445]
g       uint16   [[--, 65533, 1], [2, 32769, 5]]
lat2    float32  [[35.0, 35.00100326538086], [35.00200271606445, 35.00300216674805]]
lon2    float32  [[40.0, 40.00100326538086], [40.00200271606445, 40.00300216674805]]
```

So netCDF4-python takes the stored bits as unsigned, and its `_FillValue`,
`missing_value` and valid bounds, cast to the stored type, the same way
(`valid_range` 1 and -3 is 1 to 65533). It honors `_Unsigned` only as the
text `true` or `True` (`sTRUE` is signed), and only when auto-scale is on:
with scaling off it returns the signed codes, and then masks the signed
default fill and applies `valid_range` as signed. The 64-bit bounds of
`lvmax` and `lvr` are compared on the stored values, so 2^64 - 1 and
2^64 - 2 are told from 2^64 - 3, which they would not be as `f64`.

The default fill of an `_Unsigned` variable with no `_FillValue` (#2612).
netCDF4-python 1.7.4 and 1.7.5.1 mask none, neither the stored type's
(`su`'s -32767) nor the unsigned type's (`sneg`'s 65535): `_toma` compares
the unsigned view with the signed default, which never matches. 1.7.6
(Unidata/netcdf4-python#1547, fixed by #1548, released 2026-12-18) views
the default as unsigned first, so it masks the stored default's bits, which
read as 32769 in a short. Read with 1.7.6 (netCDF-C 4.10.1), the committed
files differ from the table in these rows, and every other row reads the
same:

```
var     netCDF4-python 1.7.6
su      [--, 1, 2, 3]
iu      [--, 4294967295, 1, 2]
smv     [--, --, 1, 2]
ssc     [32777.5, --, 10.5, 11.0]
bfalse  [-127, 1, 2, 3]       (Unidata/netcdf4-python#1546, #2562)
bTRUE   [-127, 1, 2, 3]
g       [[--, 65533, 1], [2, --, 5]]
lu      [--, 18446744073709551615, 18446744073709551614, 2]
hv      [--, 1, 2, 3]
hf      [65535, --, 1, 2]
```

Fieldglass reads every one of these as 1.7.6 does except `hf` (below), on
the raw read and the physical one alike, so the two agree on which cells
are missing (`crates/fieldglass/tests/unsigned_netcdf.rs`). The default fill
is matched by value, so `su`'s -32767, written on purpose, is masked as an
unwritten cell would be. The evidence for following 1.7.6 is in the
`_Unsigned` default fill section below.
- netCDF4-python 1.7.4 raises `TypeError` ("Cannot convert fill_value -127
  to dtype uint8") on an `_Unsigned` byte whose `valid_range` or
  `valid_max` masks anything, so that case has no oracle here.

**Known divergence: a sentinel stated past the signed range.** `mvu`'s
`missing_value` is an `int` 65534 and `hf`'s `_FillValue` an `int` 65535,
neither a value of the `short` they sit on. netCDF4-python ignores both
("cannot be safely cast") and reads 65534 and 65535 as data. They are
values of the unsigned type the variable states, so Fieldglass takes each
as that value and masks cell 0 of both, raw and physical, and reports each
as a `netcdf.attribute.unsigned-sentinel` finding, a repair. This holds up
to 32 bits; a 64-bit sentinel past the signed range is not used, as
netCDF4-python does not use it. With its `_FillValue` ignored, `hf` has
none in netCDF4-python 1.7.6, which then masks the default fill in cell 1;
in Fieldglass `hf` has the repaired one, which stands in for the default,
so cell 1 reads as 32769.

- A `valid_range` with one end that is no value of the stored type, such as
  5 and 65535 on an `_Unsigned` short: Fieldglass keeps the other end, where
  netCDF4-python drops the whole range and falls back to `valid_min` and
  `valid_max`.
- A `missing_value` of -2 and 65535 (`mvpair`, a case of the PR review, not
  in these fixtures): netCDF4-python drops the whole array, where Fieldglass
  masks both values and reports the repair of 65535.

## `_Unsigned` default fill (`netcdf_unsigned_unwritten_classic.nc`, `netcdf4_unsigned_unwritten.nc`)

Built for #2612 by `tools/build_netcdf_unsigned_unwritten_fixture.py` (run
from the repo root) with netCDF4-python 1.7.6 (netCDF-C 4.10.1, libhdf5
2.2.0), reproducible byte for byte. 1.7.6 is the first release that masks
the default fill of an `_Unsigned` variable, so the builder runs in a venv
of its own; the other builders, `tools/sentinel-requirements.txt` and
`crates/fieldglass-perf/requirements.txt` stay on 1.7.4. Every variable
states `_Unsigned = "true"` (but `w`) and has no `_FillValue`. `ub`, `us`,
`ui` and, in the NetCDF-4 file only, `ul` are a byte, short, int and int64
on `x` (4 cells), written as -1, 1 and 2 in cells 0 to 2, with cell 3
never written. `ur` is a short on the unlimited `t`, written in records 0
and 1, while the signed short `w` is written in all four. The classic file
holds the fill in `ur`'s records 2 and 3; in the NetCDF-4 file `ur`'s
dataset is two long (HDF5 fill value -32767), so a read of records 2 and 3
is past it. netCDF4-python reads, with the stored values (scaling off):

```
var  read as  netCDF4-python 1.7.6                    1.7.5.1                                   stored
ub   uint8    [255, 1, 2, 129]                        [255, 1, 2, 129]                          [-1, 1, 2, -127]
us   uint16   [65535, 1, 2, --]                       [65535, 1, 2, 32769]                      [-1, 1, 2, -32767]
ui   uint32   [4294967295, 1, 2, --]                  [4294967295, 1, 2, 2147483649]            [-1, 1, 2, -2147483647]
ul   uint64   [18446744073709551615, 1, 2, --]        [18446744073709551615, 1, 2, 9223372036854775810]
                                                                                                [-1, 1, 2, -9223372036854775806]
ur   uint16   [65535, 1, --, --]                      [65535, 1, 32769, 32769]                  [-1, 1, -32767, -32767]
w    int16    [1, 2, 3, 4]                            [1, 2, 3, 4]                              [1, 2, 3, 4]
```

The same reads come from a NETCDF3_64BIT_DATA file with all four types,
which is not committed. Fieldglass reads every variable as 1.7.6 does, raw
and physical, region and whole-variable reads alike
(`crates/fieldglass/tests/unsigned_netcdf.rs`).

Why 1.7.6 and not 1.7.5.1, or netCDF-Java:

- The NUG attribute conventions (netCDF-C v4.9.3,
  `docs/attribute_conventions.md` line 24) say of `_FillValue`: "The fill
  value is returned when reading values that were never written", and with
  no `_FillValue` the library's default for "the type of the variable"
  applies (line 28; the note on fill values in
  `docs/file_format_specifications.md`: default "fill values" "are defined
  for each type"). CF 1.12 §2.5.1 repeats it: the fill
  "is returned when reading values that were not written", and "the netCDF
  library defines a default fill value for each data type". The type is the
  stored one: a `short` cell nobody wrote holds `NC_FILL_SHORT`, -32767
  (`include/netcdf.h` line 69), whatever `_Unsigned` says, and
  `nc_inq_var_fill` reports -32767 for `us` (`Variable.get_fill_value()` in
  1.7.6).
- `_Unsigned` is not part of either text's fill rules. The NUG's best
  practices (Unidata/netcdf `NUG-main/bestpractices.md` lines 101 and 187)
  call it "a new proposed convention ... to indicate that integer data
  should be treated as unsigned" and say an unsigned variable's
  `valid_range` "should be widened if needed and stored as unsigned
  integers"; the file format spec reserves the name for bytes; CF 1.12
  does not mention it. Nothing says it changes
  which value marks an unwritten cell. So the reading that follows the text
  is that the unwritten cell is still the fill, and `_Unsigned` only says
  how to read its bits: 32769.
- `ncdump` agrees: it ignores `_Unsigned`, takes `NC_FILL_SHORT` as the fill
  of a short with no `_FillValue` (`ncdump/ncdump.c` lines 1509-1531, v4.9.3)
  and prints the unwritten cell as `_`.
- netCDF4-python 1.7.5.1 and earlier mask none, by accident: issue #1547
  calls it a bug, and its fix views the default as unsigned before the
  compare (`_toma`, `src/netCDF4/_netCDF4.pyx` v1.7.6rel line 5371).
- netCDF-Java 5.11.1 masks the unsigned type's default, 65535, by its
  source (not run here): `ConvertMissing.getFillValueOrDefault` takes the
  default of `var.getDataType()`, which `VariableDS` has already turned
  unsigned (`this.dataType = unsignedConversion.getOutType()`). An unwritten
  cell never holds 65535, so that mask finds no unwritten cell and hides a
  valid value; Fieldglass does not follow it.
- xarray 2026.12.0 masks no default fill for any variable, signed or not
  (`CFMaskCoder` reads only a stated `_FillValue` or `missing_value`), so it
  reads `us` as `65535, 1, 2, 32769`. It is no oracle for this question.
- A byte has no default fill masked, `_Unsigned` or not: the conventions say
  a byte with no `_FillValue` has every value valid (#2562), and 1.7.6
  agrees.

## A sentinel stated as an unsigned byte (`netcdf_nug_byte_classic.nc`, `netcdf4_nug_byte.nc`)

Built for #2596 by `tools/build_netcdf_nug_byte_fixture.py` (run from the
repo root) with netCDF4-python 1.7.4 (netCDF-C 4.9.3, libhdf5 1.14.6) and
h5py 3.16.0, reproducible byte for byte. Each variable is a `byte` whose
bounds and sentinels are `short` attributes, with the data written as
stored. `nb`, `nbm` and `nbu` are on `x` (6 cells); `c(y2, x2)` is a float
on the 2-D coordinates `lat2`, a byte with `scale_factor` 0.5 and
`add_offset` -90, and `lon2`, a float. `c3` and `cu` sit on `lon2` and on
`lat3`, which is `lat2` with a `missing_value` of 254 and 255, and on
`ulat`, an `_Unsigned` short stored as -1, -2, -30536 and -30535 with
`scale_factor` 0.001 and an `int` `missing_value` of 65534 and 65535.
`netcdf_nug_byte_classic.nc` is
NETCDF3_CLASSIC; `netcdf4_nug_byte.nc` is NetCDF-4 and adds `hnb`, which
h5py writes into it afterwards with a `short` `_FillValue` of 255, which
netCDF-C will not write.

netCDF4-python 1.7.4 with auto mask-and-scale on reads, `--` being a masked
cell, beside the stored values (1.7.6 reads every row the same, #2612):

```
var    netCDF4-python                    stored                     attributes
nb     [-1, 0, 5, -128, 127, -2]         [-1, 0, 5, -128, 127, -2]  valid_range 0, 255; missing_value 255
nbm    [--, --, --, 0, 1, 2]             [-2, -128, -1, 0, 1, 2]    valid_min 0; valid_max 255; missing_value 254, 128, 300
nbu    [-1, 0, 5, -128, 127, -2]         [-1, 0, 5, -128, 127, -2]  nb's, and _Unsigned "false"
lat2   [[-90.5, -91], [-91.5, -92]]      [[-1, -2], [-3, -4]]       valid_range 0, 255; missing_value 255
lat3   [[-90.5, -91], [-91.5, -92]]      [[-1, -2], [-3, -4]]       valid_range 0, 255; missing_value 254, 255
ulat   [[65.535, 65.534], [35, 35.001]]  [[-1, -2], [-30536, -30535]]  _Unsigned "true"; missing_value int 65534, 65535
NetCDF-4 only:
hnb    [-1, 0, 5, -128, 127, -2]         [-1, 0, 5, -128, 127, -2]  valid_range 0, 255; _FillValue 255
```

It warns "not used since it cannot be safely cast to variable data type"
for every bound and sentinel past a byte: each `valid_range`, `nbm`'s
`valid_max` and `missing_value`, and every `missing_value` and `_FillValue`
of 255. It uses `nbm`'s `valid_min` of 0, so the negative bytes are masked.

**Known divergence.** Fieldglass reads a byte whose valid range is one of
unsigned bytes as unsigned, as the NUG allows for byte data (#2570), and
reads its `_FillValue` and `missing_value` in the same view (#2596): an
entry from 128 to 255 is the stored byte whose bits it is, 255 being -1.
So it reads, raw and then physical:

```
var    raw                                 physical
nb     [--, 0, 5, -128, 127, -2]           [--, 0, 5, 128, 127, 254]
nbm    [--, --, -1, 0, 1, 2]               [--, --, 255, 0, 1, 2]
nbu    [-1, 0, 5, -128, 127, -2]           [-1, 0, 5, -128, 127, -2]
hnb    [--, 0, 5, -128, 127, -2]           [--, 0, 5, 128, 127, 254]
```

and places `lat2` at [[--, 37], [36.5, 36]] degrees north, `lat3` at
[[--, --], [36.5, 36]] and `ulat` at [[--, --], [35, 35.001]]. The raw
decode masks every `missing_value` entry, as the CF rule does (#2782), and
so does placement, which reads a coordinate's every stated sentinel. `ulat` is #2550's repair: netCDF4-python
ignores the `int` 65534 and 65535 on a short and places the stored -1 and
-2 at 65.535 and 65.534 degrees. `nbm`'s 300 is no byte either way and masks
nothing. Each repaired entry is a `netcdf.attribute.unsigned-sentinel`
finding, and 300, and `nbu`'s 255s, which `_Unsigned` "false" leaves
signed, are `cf.attribute.value-of-type` findings
(`crates/fieldglass/tests/nug_byte_sentinel.rs`).

## A `double` sentinel on a `float` (`netcdf_narrowed_sentinel_classic.nc`, `netcdf4_narrowed_sentinel.nc`)

Built for #2700 by `tools/build_netcdf_narrowed_sentinel_fixture.py` (run
from the repo root) with netCDF4-python 1.7.4 (netCDF-C 4.9.3, libhdf5
1.14.6), h5py 3.16.0 and scipy 1.18.0, reproducible byte for byte. Each
variable is a `float` on `(y, x)`, 2 by 2, with `double` sentinels, its
data written as stored; the values below are in C order. netCDF4-python writes `fm`, `fz` and `fp` in both files.
netCDF-C refuses a `_FillValue` of another type than its variable
(NC_EBADTYPE), so `sf` and `sz` are written by scipy's `netcdf_file` into
the NETCDF3_CLASSIC `netcdf_narrowed_sentinel_classic.nc`, and by h5py, as
contiguous datasets, into the NetCDF-4 `netcdf4_narrowed_sentinel.nc`.

netCDF4-python 1.7.4 with auto mask-and-scale on, and xarray 2026.7.0,
read both files alike, `--` being a masked cell:

```
var  netCDF4-python                stored                         attributes (double)
fm   [1e20, 1, -999.9, 2]          [1e20, 1, -999.9, 2]           missing_value 1e20, -999.9
fz   [0, 3.4028235e38, 1, 2]       [0, 3.4028235e38, 1, 2]        missing_value 1e-46, 1e40
fp   [0.2, 2, 4, 6]                [0.1, 1, 2, 3]                 scale_factor 2; missing_value 0.1
sf   [1e20, 1, --, 2]              [1e20, 1, 9.96921e36, 2]       _FillValue 1e20
sz   [0, 1, --, 2]                 [0, 1, 9.96921e36, 2]          _FillValue 1e-46
```

It warns "not used since it cannot be safely cast to variable data type"
for every sentinel, and masks netCDF's default `float` fill in place of
each `_FillValue` it does not use. xarray 2026.7.0 masks no sentinel
either.

**Known divergence (owner decision on #2700).** The CF conventions give a
`_FillValue` and a `missing_value` the type of their data variable
(Appendix A, type D; 2.5.1), so Fieldglass reads a `double` one on a
`float` as the nearest `float`, as xarray 2026.12.0 does
(pydata/xarray#11824), and reports it as repaired under
`cf.attribute.value-of-type`. One that rounds to zero (1e-46) or rounds
past the `float` range, to an infinity (1e40), is kept as stated, matches
nothing, and is reported as ignored. So Fieldglass reads, raw and then physical:

```
var  raw                         physical
fm   [--, 1, --, 2]              [--, 1, --, 2]
fz   [0, 3.4028235e38, 1, 2]     [0, 3.4028235e38, 1, 2]
fp   [--, 1, 2, 3]               [--, 2, 4, 6]
sf   [--, 1, 9.96921e36, 2]      [--, 1, 9.96921e36, 2]
sz   [0, 1, --, 2]               [0, 1, --, 2]
```

The raw decode masks every `missing_value` entry, as the CF rule does
(#2782). `sf`'s narrowed `_FillValue` is used,
so the default fill there is data; `sz`'s is not, so the default fill is
masked in its place (`crates/fieldglass/tests/narrowed_sentinel.rs`).

xarray 2026.12.0 (netCDF4 and scipy engines, both files) reads `fm`, `fp`
and `sf` as Fieldglass does. It casts 1e-46 to 0, so it reads `fz` as
`[--, 3.4028235e38, 1, 2]` and `sz` as `[--, 1, 9.96921e36, 2]`, masking
the stored 0; Fieldglass keeps such a sentinel as stated, as it does on
Zarr (#2663).

More edges, in a classic file the test builds
(`a_float_sentinel_is_kept_only_when_it_rounds_past_the_range_and_an_int_one_is_narrowed`,
`crates/fieldglass/tests/out_of_type_attributes.rs`), measured with
netCDF4-python 1.7.6 and xarray 2026.12.0 on the same bytes written by
netCDF4-python:

- **Known divergence (#2717):** a `double` `missing_value` of 3.4028235e38
  on a `float` holding `f32::MAX`. It is past the `float` range as stated,
  but rounds to `f32::MAX`, so Fieldglass reads it as `f32::MAX`, masks
  that cell and reports a repair, as the CF conventions give a sentinel
  the type of its variable (Appendix A, type D) and the only `float` it can
  be is `f32::MAX`. So for -3.40282346638529e38, `-FLT_MAX` printed to 15
  significant digits, on a stored `-f32::MAX`, as a `_FillValue` or a
  `missing_value`. netCDF4-python and xarray 2026.12.0 mask nothing: xarray
  checks the stated value against the type's range. #2700 kept such a
  sentinel as stated, matching xarray; the spec comes first
  (`.claude/rules/conventions.md`). Near the edge of the range, only a
  sentinel that rounds past it, to an infinity, such as 1e40, is kept as
  stated.

  A `valid_range` end of -3.40282346638529e38 is read as `-f32::MAX` too,
  so the range is used and masks the values outside it (`frange`'s 20),
  where netCDF4-python leaves the range out ("valid_range not used since
  it cannot be safely cast").

  `crates/fieldglass/tests/narrowed_sentinel.rs`
  (`a_classic_sentinel_that_rounds_to_the_largest_float_masks_it`,
  `a_netcdf4_sentinel_that_rounds_to_the_largest_float_masks_it`) patches
  `fz` in both fixtures above, its first `missing_value` 1e-46 to
  -3.40282346638529e38 and its stored `f32::MAX` to `-f32::MAX`; the
  NetCDF-4 patch re-checksums the attribute's header chunk. Fieldglass
  reads `fz` as `[0, --, 1, 2]`, raw and physical. On the same patched
  bytes xarray 2026.12.0 (netCDF4 and scipy engines) and netCDF4-python
  1.7.4 read `[0, -3.4028235e38, 1, 2]`, masking nothing.
- **Known divergence:** an `int` `missing_value` of 16777217 on a `float`
  holding 16777216. It is no `float`, so Fieldglass reads it as the nearest
  one, 16777216, masks that cell and reports a repair, as the CF
  conventions give a sentinel the type of its variable. netCDF4-python
  1.7.6 and xarray 2026.12.0 mask nothing.

kerchunk 0.2.10's reference to `netcdf4_narrowed_sentinel.nc` is in
`crates/fieldglass/tests/fixtures/kerchunk_netcdf/` (that directory's
NOTICE.md entry). kerchunk 0.2.10 cannot translate
`netcdf_narrowed_sentinel_classic.nc`: `NetCDF3ToZarr` takes a variable's
`missing_value` as its `fill_value` with `float()`, which raises
`TypeError` on `fm`'s two entries.

## Byte grids read as unsigned by their valid range (`netcdf_nug_byte_listed_classic.nc`)

Built for #2632 by `tools/build_netcdf_nug_byte_listed_fixture.py` (run from
the repo root) with netCDF4-python 1.7.4 (netCDF-C 4.9.3), reproducible byte
for byte. A NETCDF3_CLASSIC file of six 2 x 2 `byte` variables on `y` and
`x`, each holding the stored -1, 0, 5 and -128, with `short` bounds and no
`_Unsigned`: `gdal` (`valid_range` 0, 255), `minmax` (`valid_min` 0,
`valid_max` 255), `b200` (`valid_range` 0, 200), `signed` (`valid_range`
-100, 100), `plain` (none) and `past` (`valid_range` 0, 300). Unlike the
bytes of `netcdf_nug_byte_classic.nc`, these are data variables a listing
offers, so the conformance suite's `reads_as/nug_byte/` cases record
`readsAs` for them. `crates/fieldglass/tests/reads_as.rs` requires the file
to list and read as the same variables written by the test.

netCDF4-python 1.7.4 reads every one as signed, `--` being a masked cell:

```
gdal    [-1, 0, 5, -128]
minmax  [--, 0, 5, --]
b200    [-1, 0, 5, -128]
signed  [-1, 0, 5, --]
plain   [-1, 0, 5, -128]
past    [-1, 0, 5, -128]
```

It warns "not used since it cannot be safely cast to variable data type"
for `gdal`'s, `b200`'s and `past`'s `valid_range` and `minmax`'s
`valid_max`, and uses `minmax`'s `valid_min` of 0 alone.

**Known divergence.** As for `netcdf_nug_byte_classic.nc`, Fieldglass reads
a byte whose valid range is one of unsigned bytes as unsigned (#2570):
`gdal`, `minmax` and `b200` list `readsAs` `ubyte` and read as 255, 0, 5 and
128, with `b200`'s 255 past its range and masked. `signed`, `plain` and
`past` stay `byte`, `signed` masking -128, and `past`'s
`valid_range` left out whole, as 300 is no byte.

## Mask attributes in every storage (`hdf5_mask_attributes.h5`, `hdf5_mask_attributes_shared.h5`)

Built for #2615 by `tools/build_hdf5_mask_attribute_fixtures.py` (run from
the repo root, under the 4 GB memory cap) with h5py 3.16.0 (libhdf5 2.0.0),
`libver="latest"`: 18,358 and 13,364 bytes. The plain file rebuilds byte
for byte. Object header timestamps are turned off, the committed type's
too (h5py's `TypeID.commit` takes no creation property list, so the
builder commits it through libhdf5's `H5Tcommit2`), but libhdf5 still
writes them in the shared file's superblock extension header, so a rebuild
of that file differs in those four timestamps and that header's checksum
(bytes 54 to 69 and 93 to 96).
A value decode looks up by name the attributes its mask reads, and these
files hold each of them in every storage an attribute can have.

Each file has twelve datasets. Six sets of attributes are each written on
`<set>_compact`, in the object header, and on `<set>_dense`, after ten
`int32` attributes `a00` to `a09`, which puts all of them in dense storage
(libhdf5 keeps eight compact). The `short` data is [-999, 1, 5, -32767, -1,
7] and the `byte` data [-1, 1, 2, -127, 3].

- `fill`: `short`, `_FillValue = -999`, `missing_value = 5`.
- `unsigned`: `short`, `_Unsigned = "true"` (fixed-length text, as
  netCDF-C writes it), `missing_value = 65535` (`<u2`).
- `range`: `byte`, `valid_range = [0, 255]`, `_FillValue = 255`, both
  `short`.
- `minmax`: `byte`, `valid_min = 0`, `valid_max = 255`, `_FillValue = 255`,
  all `short`.
- `none`: `short`, no mask attribute; the compact dataset has `units = "1"`.
- `committed`: `fill`'s attributes, of the committed datatype `short_t`
  (`<i2`), so each attribute's datatype is a shared message.

`hdf5_mask_attributes_shared.h5` is the same, in a file whose creation
property list has one shared message index, for attribute messages at a
minimum size of 1 byte, set through ctypes as for `hdf5_sohm.h5`. Every
attribute message is then in the shared message heap: a compact one is a
shared message in the object header, and a dense one a name-index record
flagged as shared.

h5py reads every attribute back from every dataset, and the builder checks
which datasets h5py reports past the compact count. netCDF-C 4.9.3
(netCDF4-python 1.7.4) refuses to open either file ("NetCDF: HDF error"),
so the masks `tests/hdf5_mask_attributes.rs` expects are Fieldglass's rule
(`Masked::of_variable`), which the compact fixtures above check against
netCDF4-python: `fill` and `committed` mask positions 0 and 2, `unsigned`
3 and 4, `range` and `minmax` 0, and `none` 3. The test asserts each
storage gives the same mask as the compact dataset in the plain file.

## A byte range stated as text (`text_byte_range_classic.nc`, `text_byte_range_netcdf4.nc`)

Built by `tools/build_netcdf_text_byte_range_fixtures.py` with
netCDF4-python 1.7.4 (netCDF-C 4.9.3, numpy 2.4.6), for #2784. The output
is the same byte for byte on a rebuild. Each file holds, on `x` (4), four
`byte`s of the stored bits 0, 100, -128 and -1, which read as unsigned are
0, 100, 128 and 255:

- `t`, with `valid_range` the text `"0 255"` and `missing_value` the text
  `"255"` (`NC_CHAR`; in the NetCDF-4 file an HDF5 fixed-length string);
- `n`, with `valid_range` the `short`s 0 and 255 and `missing_value` the
  `short` 255;
- `m`, with `valid_range` the text `"0 255"` beside `valid_min` and
  `valid_max` the `short`s 0 and 255;
- `h`, with `valid_min` the text `"0"` beside `valid_max` the `short` 255.

`text_byte_range_classic.nc` is NETCDF3_CLASSIC (472 bytes) and
`text_byte_range_netcdf4.nc` NETCDF4 (9137 bytes).

What the builder measured:

- netCDF-C's `nc_get_att_int` on either text of `t` returns `NC_ECHAR`
  (-56, "Attempt to convert between text & numbers"); on `n` it gives
  `[0, 255]` and `[255]`.
- netCDF4-python reads `t` by raising `OverflowError: Python integer 255
  out of bounds for int8` (its `_check_safecast` catches only
  `ValueError`). It reads `n` as 0, 100, -128, -1, masking nothing, and
  warns that `missing_value` and `valid_range` are "not used since it
  cannot be safely cast to variable data type".
- netCDF4-python reads `m` as 0, 100, masked, masked: it uses the numeric
  `valid_min` 0 alone, and warns that `valid_range` and `valid_max` are not
  used. It reads `h` as 0, 100, -128, -1, using neither bound.

Fieldglass reads `n` as unsigned bytes, as the NUG lets a byte's bounds be
"of a signed integral type to specify the intended range": 0, 100, 128 and
masked, the `missing_value` 255 read as the stored -1 with a
`netcdf.attribute.unsigned-sentinel` repair. It reads `t` as signed: a text
has no integral type, so its numbers are read as the `byte` they are
stated on (#2719), where 255 is no value. Nothing is masked, and each text
is one ignored `cf.attribute.value-of-type` finding. It reads `m` as
unsigned, 0, 100, 128 and 255: the numeric `valid_min` and `valid_max` make
the byte unsigned, and the text range is then read in unsigned bytes and
used, a repair. It reads `h` as signed: one bound is text, so no bound
stated as numbers makes a range of unsigned bytes. Its text `valid_min` 0
is used (a repair), which masks the two negative bytes, and its
`valid_max` 255 is no byte and is ignored. `tests/text_cf_attributes.rs`
(`a_byte_range_stated_as_text_reads_the_bytes_as_signed_and_says_so` and
`a_byte_made_unsigned_by_numeric_bounds_reads_its_text_range_as_unsigned`)
asserts all four, on both files.

## A sentinel stated as text (`text_sentinel_cdf5.nc`, `text_sentinel_netcdf4.nc`)

Built by `tools/build_netcdf_text_sentinel_fixtures.py` with netCDF4-python
1.7.4 (netCDF-C 4.9.3), for #2719. Each variable is on `x` (4) and has no
`_FillValue` of its own.

- `text_sentinel_cdf5.nc` (CDF-5, 508 bytes): `int64` `t` of 2^53,
  2^53 + 1, 1 and 2, with `missing_value` the `NC_CHAR` text
  `"9007199254740993"`, 2^53 + 1, which no `f64` holds; `int64` `p` of
  2^63 - 1, 1, 2 and 3 with `missing_value` `"9223372036854775808"`
  (2^63), and `uint64` `q` of 2^64 - 1, 1, 2 and 3 with
  `"18446744073709551616"` (2^64), each one past its type and the `f64`
  its largest value widens to.
- `text_sentinel_netcdf4.nc` (NetCDF-4, 10517 bytes): the same `t` with its
  `missing_value` as an `NC_STRING` (`setncattr_string`, an HDF5
  variable-length string); `c`, the same as `NC_CHAR` (an HDF5
  fixed-length string); `short` `u` of -50, 0, 5000 and 10000 with
  `missing_value` the `NC_STRING` `"5000"`; `p` and `q` with theirs as
  `NC_STRING`, and `pc` and `qc` as `NC_CHAR`.

netCDF4-python masks nothing in `t`, `c` and `u` and warns
"missing_value not used since it cannot be safely cast to variable data
type"; reading `p`, `q`, `pc` or `qc` it raises `OverflowError: Python int
too large to convert to C long`. Fieldglass
reads a text that holds numbers alone as those numbers, says so in a
`cf.attribute.value-of-type` finding, and masks them in the raw and the
physical read alike, as `tests/text_cf_attributes.rs` asserts: the
`int64`s read as 2^53, masked, 1 and 2, and `u` as -50, 0, masked and
10000. The 2^53 + 1 is compared as the integer the text states, not as the
`f64` it reads as, which is 2^53. So are 2^63 and 2^64, which are no value
of their types, so nothing is masked and the finding says the text is not
used.

## CF attributes stated as strings (`string_array_cf_attributes.nc`)

Built by `tools/build_netcdf4_string_array_cf_attribute_fixtures.py` with
netCDF4-python 1.7.4 (netCDF-C 4.9.3) and h5py 3.16.0, for #2783,
reproducible byte for byte. `string_array_cf_attributes.nc` (NetCDF-4,
21079 bytes) holds on `x` (4) the `short`s -50, 0, 1 and 2, with no
`_FillValue`, as each of:

- `m`, with `missing_value` the `NC_STRING`s "1" and "2";
- `r`, with `valid_range` the `NC_STRING`s "0" and "1";
- `lo`, with `valid_min` the `NC_STRING`s "1" and "2";
- `hi`, with `valid_max` the `NC_STRING`s "0" and "1";
- `s`, with `scale_factor` the one `NC_STRING` "0.5";
- `sa`, with `scale_factor` the `NC_STRING`s "0.5" and "0.25";
- `o`, with `add_offset` the `NC_CHAR` text "10";
- `po`, `ps` and `pl`, with `scale_factor` the `float` 2 and `add_offset`
  the `NC_CHAR` text "10", the one `NC_STRING` "10", or the `NC_STRING`s
  "10" and "20";
- `pt`, with `scale_factor` the one `NC_STRING` "2" and `add_offset` the
  `float` 10.

netCDF-C refuses to write a `_FillValue` of `NC_STRING`s on a `short`
("NetCDF: Invalid argument"). So h5py adds one, the strings "1" and "2",
to a last `short` `f` of -50, 0, 1 and -32767, netCDF's default `short`
fill, which netCDF4-python wrote.

netCDF4-python 1.7.4 with auto mask-and-scale on masks nothing in `m`, `r`,
`lo` and `hi`, and warns "<attribute> not used since it cannot be safely
cast to variable data type" for each. It warns the same for `f` and masks
its default fill, -32767. It does no unpacking of `sa` ("invalid
scale_factor or add_offset attribute, no unpacking done..."), and fails
on a read of `s` and `pt` (`TypeError`, numpy's string multiply) and of
`o`, `po` and `ps` (`UFuncTypeError`). It does no unpacking of `pl`
either. Fieldglass uses none of these attributes, and unpacks by neither of
a pair when one of it is no number: it reads every cell as stored, masks
`f`'s default fill in the raw and the physical read alike, and lists each
attribute as one ignored finding, `cf.attribute.value-of-type` for a
sentinel or bound and `cf.attribute.packing-type` for a scale or offset,
as `tests/string_array_cf_attributes.rs` asserts. Before #2783 the
`float` `scale_factor` of `po`, `ps` and `pl` was applied alone, so each
read as -100, 0, 2 and 4. The conventions give each of
them a numeric type. It does not read each string as a number, as it reads
one text that holds numbers alone (#2719), because neither reference reads
them and the CF and NUG text gives these attributes no string form.

## A `missing_value` of more than one value (`multi_missing_value_classic.nc`, `multi_missing_value_netcdf4.nc`)

Built by `tools/build_netcdf_multi_missing_value_fixtures.py` with
netCDF4-python 1.7.4 (netCDF-C 4.9.3), for #2782, reproducible byte for
byte. `multi_missing_value_classic.nc` (448 bytes) is NETCDF3_CLASSIC and
`multi_missing_value_netcdf4.nc` (9348 bytes) NETCDF4. Each variable is on
`x` (8), written with no `_FillValue`:

- `short` `t` with `missing_value` the `NC_CHAR` text `"1 2 3"`;
- `short` `n` with `missing_value` the `short`s 1, 2 and 3;
- `short` `u` with `_Unsigned = "true"` and `missing_value` the `int`s
  65534 and 65535;
- `float` `f` with `missing_value` the `double`s 1e20 and 2.5;
- NetCDF-4 only: `short` `s` with `missing_value` the `NC_STRING` `"1 2"`.

netCDF4-python 1.7.4 with auto mask-and-scale on reads both files alike,
`--` being a masked cell:

```
var  netCDF4-python                                   stored
t    [-50, 0, 1, 2, 3, 5000, --, 7]                   [-50, 0, 1, 2, 3, 5000, -32767, 7]
n    [-50, 0, --, --, --, 5000, --, 7]                as t
u    [65486, 0, 65534, 65535, 3, 5000, 32769, 7]      [-50, 0, -2, -1, 3, 5000, -32767, 7]
f    [-50, 0, 1e20, 2.5, 3, 5000, --, 7]              [-50, 0, 1e20, 2.5, 3, 5000, 9.96921e36, 7]
s    [-50, 0, 1, 2, 3, 5000, --, 7]                   as t
```

It masks every entry of a numeric `missing_value` of the variable's type,
and warns "missing_value not used since it cannot be safely cast to
variable data type" for the rest. Fieldglass reads text that holds numbers
alone as those numbers (#2719), an `_Unsigned` variable's sentinel stated
as an unsigned value as the stored value it stands for (#2550), and a
`double` on a `float` as the nearest `float` (#2700); those are the known
divergences recorded above. Then it masks every entry, in the raw read as
in the physical one, as `tests/multi_missing_value.rs` asserts: `t` and `n`
mask 1, 2, 3 and -32767, `s` 1, 2 and -32767, `u` -2, -1 and -32767, and
`f` 1e20, 2.5 and the default fill. Before #2782 the raw read masked only
the first entry.

## Variables stored under `_nc4_non_coord_` (`netcdf4_non_coord_named_dims.nc`, `hdf5_non_coord_prefix.h5`)

Built by `tools/build_netcdf4_non_coord_fixtures.py` under a 4 GiB memory
cap, for #2768, reproducible byte for byte: netCDF4-python 1.7.4
(netCDF-C 4.9.3, libhdf5 1.14.6) for the NetCDF-4 file, h5py 3.16.0
(libhdf5 2.0.0, `libver=("earliest", "v108")`) for the HDF5 one. The same
script writes each file's kerchunk reference, recorded in
`crates/fieldglass/tests/fixtures/NOTICE.md`.

netCDF-C stores a variable that is named like a dimension of its group,
but is not that dimension's coordinate variable, under the HDF5 name
`_nc4_non_coord_<name>`, as the dimension's scale has the name
(`give_var_secret_name` in `libhdf5/hdf5var.c`, the prefix
`NON_COORD_PREPEND` in `libhdf5/hdf5internal.h`). A variable whose first
dimension has its name is that dimension's coordinate variable, a scale of
its rank, and keeps its own name. On reading, `read_var` in
`libhdf5/hdf5open.c` takes the prefix off any dataset name that starts
with it and is longer than it. It does so in any HDF5 file it opens, with
or without `_NCProperties`, and h5netcdf 1.x does the same (`core.py`,
`name.replace("_nc4_non_coord_", "")`).

`netcdf4_non_coord_named_dims.nc` (10751 bytes) has the dimensions `time`
(2), `y` (3) and `x` (4); `lat(y, x)` in `degrees_north`; `x(y, x)` in
`degrees_east`, stored as `_nc4_non_coord_x`, with a `missing_value` of
`"-999"` stated as text; `v(time, y, x)` (0 to 23) with `coordinates =
"lat x"`; and in the group `g` the dimension `z` (2) and `z(time, z)` (1 to
4), stored as `g/_nc4_non_coord_z`.

`hdf5_non_coord_prefix.h5` (14128 bytes) is plain HDF5 with the names
netCDF-C never writes:

- the dimension scale `x` (1, 2, 3) and `_nc4_non_coord_x` (11, 12, 13) on
  it;
- the group `w` and the dataset `_nc4_non_coord_w` (21, 22);
- `_nc4_non_coord_y` (31, 32, 33), with no scale and no `y` beside it;
- `_nc4_non_coord_` (41, 42), the prefix alone, and `_NC4_NON_COORD_u`
  (51, 52), in capitals;
- the dimension scale `_nc4_non_coord_s` (61, 62) and `t` (71, 72) on it;
- `_nc4_non_coord_r` (1), an object reference, which netCDF-C leaves out;
- `_nc4_non_coord_q` (81, 82, 83), stored with HDF5's scale-offset filter.

Each `<file>.oracle.json` is netCDF4-python's listing, every variable with
its dimensions and values, and libnetcdf's own list of the root's
variables by id through `ctypes`:

```
netcdf4_non_coord_named_dims.nc   / lat (y, x), x (y, x), v (time, y, x); /g z (time, z)
hdf5_non_coord_prefix.h5          / _NC4_NON_COORD_u, _nc4_non_coord_, s, w, t on _nc4_non_coord_s
                                    x (x) = 1, 2, 3; y (x) = 31, 32, 33; q (x) = 81, 82, 83
  libnetcdf, by id                  _NC4_NON_COORD_u, _nc4_non_coord_, q, s, w, x, y, t, x
  nc_inq_varid("x")                 8, the second x, which is the scale x
```

netCDF-C names a dimension by its scale's HDF5 name, so the scale
`_nc4_non_coord_s` is the dimension `_nc4_non_coord_s` and the variable
`s`. `y`, `w` and the other scale-less datasets join a dimension of their
length as `create_phony_dims` puts them (#2752). Fieldglass reads both
files as these listings give them, `tests/hdf5_non_coord_names.rs`
asserting each name, axis and value, with one known divergence: the root
of `hdf5_non_coord_prefix.h5` has the variable `x` already, so
`_nc4_non_coord_x` keeps its name. netCDF-C lists two variables named `x`,
a lookup by the name finding the one read last, and netCDF4-python, which
keys variables by name, shows only that one. Fieldglass lists both, each
under a name of its own. A group `w` does not keep `_nc4_non_coord_w` from
`w`, as netCDF-C lists the two side by side. `_nc4_non_coord_r` is left out
as `r`, and `q` is listed and named among the arrays a read cannot decode,
as Fieldglass does not undo the scale-offset filter.

The test `a_read_names_the_variable_by_its_listed_name` patches the
contiguous data address of `_nc4_non_coord_y` (stated at 8224, 12 bytes)
and of `_nc4_non_coord_x` (2060, 12 bytes) in a copy of
`hdf5_non_coord_prefix.h5` to 2^40, so the read runs past the file. The
file's object headers are version 1, which carry no checksum.

| File | Bytes | SHA-256 |
|---|---|---|
| `netcdf4_non_coord_named_dims.nc` | 10751 | `cfdfad9f019f37173756684c56107704064e15ed6cd09892ba2a9ab010b86c35` |
| `netcdf4_non_coord_named_dims.nc.oracle.json` | 2548 | `269c27de0f7cc11bed97bd68780c7b3dc331e30d828fd2b44abf6d36a07caca5` |
| `hdf5_non_coord_prefix.h5` | 14128 | `29094ef59d9c8ff7895efac86cfc9082c061a4b73c01fe39b31ae5a78bd74801` |
| `hdf5_non_coord_prefix.h5.oracle.json` | 2744 | `e89f013761ac2309b88661580d48a4be38627853f3af46ffe0a8a04d344e913e` |

## A `NaN` `_FillValue` or `missing_value` (`nan_sentinel_classic.nc`, `nan_sentinel_netcdf4.nc`)

Built by `tools/build_netcdf_nan_sentinel_fixtures.py` with netCDF4-python
1.7.4 (netCDF-C 4.9.3), for #2788, reproducible byte for byte.
`nan_sentinel_classic.nc` (308 bytes) is NETCDF3_CLASSIC and
`nan_sentinel_netcdf4.nc` (17336 bytes) NETCDF4. On `x` (4):

- `float` `fv` with `_FillValue` NaN, holding 1, NaN, 3, 4;
- `double` `mv` with `missing_value` NaN and no `_FillValue`, holding 1,
  NaN, 3, 4;
- `float` `nn` with `_FillValue` -999, holding 1, NaN, 3, -999.

The NETCDF4 file also has, on the unlimited `t`, `float` `full` holding 1,
2, 3, 4, which makes `t` 4 long, and `float` `part` with `_FillValue` NaN,
written for records 0 and 1 only, in chunks of 4. Its dataset is 2 long, so
records 2 and 3 are read past its extent as its fill, NaN. It also has
`double` `lat` (3) with `_FillValue` NaN holding 10, NaN, 30, as xarray
writes a float coordinate, `double` `lon` (2) holding 0, 1, and `float`
`field` on them, all ones, whose slice `crates/fieldglass/tests/non_finite_coordinates.rs`
checks is refused as a latitude at a fill value.

netCDF4-python 1.7.4 with auto mask-and-scale on reads both files alike,
`--` being a masked cell:

```
var   netCDF4-python
fv    [1.0, --, 3.0, 4.0]
mv    [1.0, --, 3.0, 4.0]
nn    [1.0, nan, 3.0, --]
full  [1.0, 2.0, 3.0, 4.0]
part  [1.0, 2.0, --, --]
lat   [10.0, --, 30.0]
lon   [0.0, 1.0]
```

A NaN sentinel masks every NaN cell, and a NaN cell is data when no
sentinel is NaN. Fieldglass's raw and physical reads mask the same cells as
netCDF4-python in each, as `tests/nan_sentinel.rs` asserts. Before #2788
the raw read compared with `==`, so it masked no NaN cell of `fv`, `mv` or
`part`, while the physical read did.
