# Architecture — Level 2: trait seams

A reader can't know at compile time which packing or projection a file uses; the
file's own type codes decide. Each trait below is the dispatch point for one of
those choices: the code selects the implementer, and everything downstream calls
through the trait rather than naming the variant.

There is no trait over the readers themselves. Each format crate exposes a
concrete reader — `Grib1Reader`, `Grib2Reader`, `NetcdfReader`, `ZarrStore` —
and `Session` holds one per open container: a GRIB reader directly, and a
NetCDF file or Zarr store as the `ArraySource` it presents. The addon's GRIB
and Zarr handles hold a `Session`; only its NetCDF path drives `NetcdfReader`
itself, through the umbrella's re-export
([ADR-0006](../decisions/0006-hosts-are-bindings-over-a-plain-data-api.md),
[`planned/03-composition.md`](planned/03-composition.md)). What used to sit here
was a pair of traits declaring every method without a receiver, so no
implementation of them could address a file; #540 deleted them along with the
two stub impls that satisfied them. If a reader seam is wanted later it gets
designed from the surface the consumers actually share.

In each diagram below the implementers point at the trait they satisfy.

## Byte access

`ByteSource` is where bytes come from ([ADR-0005](../decisions/0005-byte-access-and-the-remote-seam.md),
#438). Unlike the other seams here it does not dispatch on a code in the file —
it dispatches on where the file *is*. A reader resolves the ranges an operation
needs, prefetches them in one batch, and reads them back synchronously, so a
transport can be swapped underneath without any decoder learning it exists.

The implementers today are the byte buffers the readers already hold (`[u8]`
and `Vec<u8>`), which is what makes the migration incremental: passing a
`Vec<u8>` where a `ByteSource` is wanted already works. `Box`, `Arc` and `&`
forward to the source they hold, and core's `testing` module wraps sources for
tests. NetCDF has two of its own: `Addressed`, described below, and
`Watched`, which notes a failed read so that findings from a walk that hit
one are not kept (#2477). HTTP range (#247)
would add another. A store of named objects goes through a sibling trait,
`ObjectSource` (#680), so a remote Zarr store on S3 (#252, still open) will be
a host filling that trait rather than `ByteSource`.

**Both NetCDF readers are on it** — classic with #438, HDF5 with #682 — and the
two show the seam's range. Classic satisfies ADR-0005's *strong* form: every
offset is in the header, so `variable_plan` states a complete list of ranges
before a data byte is touched. HDF5 satisfies only the weak one, and the
architecture follows from that rather than from preference. Its traversal is a
chain of dependent reads — [superblock](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsec_fmt3_boot_super), [object header](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsec_fmt3_dataobject_hdr), group [B-tree](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsec_fmt3_infra_btrees), [fractal
heap](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsec_fmt3_infra_fractalheap), [chunk index](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#sec_fmt3_appendixc), each address inside the structure before it — so nothing can
be resolved up front and the walk prefetches nothing. The one place a real plan
exists is *after* the chunk index has been walked, and that is the one place
`prefetch` is called: a variable's stored bytes are one batch and then reads.

**So are both GRIB readers** (#697), and they sit between the two. Decode is
the strong form: a message's header records where its bitmap and data sit, so
each decode prefetches those sections in one batch and reads exactly them.
Finding the messages is the weak form: offset *N + 1* comes from message *N*'s
length field, and anything that is not the start of a message is stepped over
a byte at a time. The scan reads that search in growing windows
(`find_forward`) and each message's headers through one cursor bounded to the
message, so skipping padding, or a message of the other edition, costs a
handful of reads rather than one per byte. The cursor is the HDF5 reader's,
moved into `core` when the GRIB scan came to need the same thing. The readers
are generic over their source with `Vec<u8>` as the default, so `from_bytes`
callers do not change. `from_message_at` reads one message at a known offset
without scanning, which is the path a sidecar index's range takes. A GRIB2
reader lists one entry per field, so a message that repeats its sections to
carry several fields (FM 92 code form, Note 4) is several entries, each with
the sections that apply to it, and a sidecar's `N.k` is that message's entry
`k - 1` (#1840).

Two consequences are worth naming because they are properties of the seam and
not of one reader. A traversal reads fields, not structures, so a `read` per
field would be a round trip per integer; the HDF5 reader and the GRIB scan pull
a **growing window** instead, which bounds both the round trips on a long
structure and the over-read on a short one. And a source may serve fewer bytes
than it was asked for — a buffer cannot, a truncated response can — so the
length is checked at the single point every read passes through, rather than at
each caller that would go on to index the result.

`identity()` is what a reader's memo keys on (ADR-0005 decision 2, #681). A
buffer identifies itself by where it begins and how far it runs; a source that
is not one contiguous buffer — a sparse map of prefetched ranges — gives the
name the host vouches for instead. A source that will not say answers `None`,
which is never reused for anything. It has to be stronger than length, because
length is not an identity: the HDF5 traversal memo keyed on it and served one
file's structure for another of the same size.

`ObjectSource` is its sibling, added by #680 under
[ADR-0010](../decisions/0010-a-common-array-model-and-containers-as-drivers.md).
`ByteSource` models **one object addressed by byte range** — a GRIB file, a
NetCDF file, an archive somebody range-fetches into. A great deal of data is not
shaped that way: a Zarr store is a key per chunk and per metadata document, a
directory is a key per file, a [kerchunk](https://fsspec.github.io/kerchunk/spec.html) document is a key per chunk pointing
into somebody else's object. They are siblings rather than one wrapping the
other, because a key-addressed store has no offsets to layer ranges over.

Two rules carry across, and they are what make a walker portable. `prefetch` is
**advisory** — a `get` works whether or not its key was prefetched, so the same
walker runs against a map, a directory and a bucket — and everything is
**synchronous**, because fetching is the host's (ADR-0005 decision 1). One rule
is new: an absent key answers `None` rather than erroring, because a sparse
array's missing chunk is its fill value and absence there is ordinary.
`require` is the other half, for a document whose absence really is a fault.

`list` and `list_children` are two different questions, and only the second one
scales (#708). `list(prefix)` returns every key beneath the prefix, so walking a
store with it enumerates every chunk of every array to find a handful of
metadata documents — nothing on a directory, millions of keys on a bucket.
`list_children(prefix)` returns the **immediate** children: objects by their key,
and child directories as the prefix they are, ending in a slash. It is provided,
filtering `list`, so no implementation has to change; a bucket-backed one
overrides it with a delimiter listing.

`ZarrStore`'s unconsolidated walk descends through it, one level at a time, and
descends into a directory only when what was found there is not an array. That
is what keeps a chunk key out of every listing: an array's directory is never
listed, so neither its chunks nor its chunk rows are ever named. The three
documents a [v2](https://zarr-specs.readthedocs.io/en/latest/v2/v2.0.html) directory may hold are *asked for* rather than looked for, one
batch per level — an absent key is `Ok(None)` here, so three speculative gets
cost a remote store less than a listing.

`MemoryObjects` is the in-memory implementation, and it holds the map and
nothing else. It used to record what was asked of it too, which made it a store
that grew a string per `get` and never emptied — fine for a test and a leak for
the host that opens a directory through it (#659). Recording is
`fieldglass_core::testing::Recording` now: one wrapper over either seam, behind
a `testing` feature enabled only from `[dev-dependencies]`. That is also where
the transport-shaped sources live — short-serving, cut off, starved,
single-range, copy-only, cache-backed, declared larger than it holds — which
every reader on these seams had written out for itself. `tests/object_source.rs`
asserts through it that a walk lists, prefetches **once**, and then reads, which
is the property a test that only checked the values would miss and the one an
implementation loses first.

`KerchunkObjects` is the second implementation, and the one that shows why the
seam is shaped this way (#705). A [kerchunk reference document](https://fsspec.github.io/kerchunk/spec.html) maps Zarr keys onto
bytes written inline, whole objects, or `[url, offset, length]` ranges of archives
nobody rewrote. Paired with one `ByteSource` per URL — which is what a host
already holds under ADR-0005 — that *is* an `ObjectSource`, so `ZarrStore` reads a
NetCDF archive or a GRIB collection described by kerchunk **with no reader
change**. Nothing in `fieldglass-zarr` knows what a reference document is, which
is what ADR-0010 means by "planned and decoded with no reader change" and why the
#658 amendment puts Zarr at the IO level rather than beside the format crates.

A source per URL rather than whole objects keyed by URL, because the other way
defeats the point: a reference document exists so a reader can take a
twenty-four-byte chunk out of a multi-gigabyte archive without holding the
archive. A key whose object the host did not bring is an **error naming the
range**, never `None` — absence on this seam means a sparse array's fill value,
and answering that for a chunk somebody failed to fetch would put fill values on
a screen and call them data.

`DirectoryObjects` is the third, and it is the **host's** (#659,
`fieldglass-napi`). A Zarr store is a directory, so the addon reads one itself —
which ADR-0005 decision 1 puts on the host deliberately. It is lazy rather than
slurped, because a store's chunks are the bulk of it and a viewer looks at one
slice, and it overrides `list_children` so opening reads the directories the
groups live in and never enumerates a chunk. A key cannot name a path outside
the root: keys come out of documents somebody else wrote, so `..` in one, or a
segment Windows reads as a drive (`C:`), is refused on every platform by never
building the path. Symlinks inside the store are followed, and only a plain
file is read as an object.

`PrefetchedObjects` is the fourth, and the map a browser fills (#1124, #1163):
what a host has fetched so far, each key bytes or absent (a 404). It differs from
`MemoryObjects` in one answer. A key it was never given is *unfetched*, which
the provided `unfetched(keys)` names, and that is not absent: absent is a
sparse array's fill value, and a chunk nobody fetched read as fill would put
fill values on a screen and call them data. `get` still answers `None` for it,
so a store's walk, which asks for documents a store may not have, opens on the
metadata alone; `ZarrStore`'s region read asks `unfetched` before it reads a
chunk and refuses with `NotFetched`, whose keys a host fetches before it reads
again (#1171). `MemoryObjects` and `DirectoryObjects` hold
a whole store, so the provided default, nothing unfetched, is their answer.

`ZipObjects` is the fifth (#2066, `fieldglass-zarr`'s `zip` feature): a store
zipped into one file, as zarr-python's `ZipStore` writes it. Like
`KerchunkObjects` it turns a `ByteSource` into keys, here from the archive's
central directory, which is all opening reads. A stored entry borrows from a
buffer, and a range of one reads only that range. A deflated entry is
inflated whole. Core holds
none of it: core's `Format::Zip` only says the bytes are an archive, and the
umbrella's `Session::open` hands them to this.

An object can also be held in part (#1123). A [Zarr shard](https://zarr-specs.readthedocs.io/en/latest/v3/codecs/sharding-indexed/index.html) is one object holding
many inner chunks and an index of where each is, so a browser fetches the index
and then the inner chunks a window needs, by range, rather than the shard.
`PrefetchedObjects::insert_range` takes each range with the object's whole
size, and three provided methods read it: `object_size(key)`,
`get_range(key, range)`, and `unfetched_ranges(wanted)`, the ranged twin of
`unfetched`. The defaults read the whole object, so a map or a directory
answers them unchanged. A key held only by range is unfetched as a whole object,
and `get` refuses it rather than answering `None`, which would read the shard as
absent. `ZarrStore` plans with them (`shard_indexes`, `inner_chunk_ranges`) and
its region read takes a shard held by range one inner chunk at a time; both
parse the index with `Sharding::read_index`, the parser the whole-shard decode
uses.

`ArraySource` is the rung above both (#658, ADR-0010's amendment to decision
3). The byte seams answer "give me these bytes"; this answers "give me this
array's values": a container's `Group` tree and a raw region read, with the [CF
mask-and-scale](https://cfconventions.org/cf-conventions/cf-conventions.html#packed-data) applied once above it, from the array's own attributes, as
`read_region_physical`. It is a trait because it is IO — the model types it
returns stay plain structs. `ZarrStore` implements it over an `ObjectSource`,
and `NetcdfArrays` over the NetCDF reader's `ByteSource` (#704). This rung is
where Zarr belongs: a store is a layout of chunks under keys rather than a
file format, so it sits beside the NetCDF readers rather than beside GRIB. A
region read spells the chunk keys it covers from core, prefetches them in one
batch and then reads them, and `tests/stores.rs` holds it to exactly
that through a recorded `MemoryObjects`.

`GeoTiffArrays` implements it over a `ByteSource` as well (#1980): each
image of a TIFF is one `(band, y, x)` array. A GeoTIFF says two things CF
would otherwise work out from attributes, so the trait has a provided
method for each, with CF's answer as the default. `stated_placement` is a
placement the container states itself, which `cf::placement` takes before
any CF rule; a GeoTIFF's is its own tags. `unpacking` is the scale, offset
and fill that apply to a region, given the region itself; the default is
the array's attributes, and a GeoTIFF answers for the bands the region
covers, from `GDAL_METADATA`. `Session` asks `unpacking` wherever it unpacks, so the
NetCDF and Zarr arrays read as they did.

`GribDecode` is a seam inside `ZarrStore` (#2065). kerchunk's `grib` codec
stores a chunk as one whole GRIB message, and `fieldglass-zarr` reads no GRIB,
since no format crate depends on another. So it parses the codec and asks a
`GribDecode` it is handed (`ZarrStore::with_grib_decoder`, an `Arc`) for the
message's values or its grid's coordinates. The `GribRequest` carries the
array's codec and the grid the array declares, which the decoder checks
against the message's before decoding, and the `GribDecoded` it returns
carries the grid it read, which the store checks again. The trait fixes the
order of the numbers, which the store cannot check: rows in the order the
message scans them, each running the way the first does, and columns read
back into rows. `GribDecoded::from_scan_order` puts a decoder's stored-order
numbers, such as eccodes' `values`, into that order, and
`coordinates_from_scan_order` does it for eccodes' coordinates, whose rows
already run one way. The umbrella's `KerchunkGrib` implements it over the GRIB1
and GRIB2 readers, and `Session::open_store` hands one to every store that
names the codec when the build has a GRIB reader. A store with none lists such
an array as undecodable, naming `grib`. The trait is public so that a caller
of `fieldglass-zarr` alone can plug in another GRIB decoder.

`fieldglass-netcdf`'s `hdf5::Addressed` is a `ByteSource` over another one,
shifted by the HDF5 [superblock](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsec_fmt3_boot_super)'s base address, so a file that begins with a
userblock is walked with the addresses it states (#936). It is the one place
an HDF5 address becomes a file offset.

The Node addon's `FileSource` is a file on disk read by range (#1987). The
extension hands it to `Session::attach_grid_source` for the files beside an
ICON field, so a file that holds no coordinates for it is refused from its
headers, and a grid NetCDF file is read for its header and `clat` and `clon`
only.

```mermaid
classDiagram
    class ByteSource {
        <<trait>>
        one object, addressed by range
        +size() u64
        +prefetch(ranges) (advisory)
        +read(range) Cow
        +identity() Option~SourceIdentity~
    }
    class ObjectSource {
        <<trait, #680>>
        keys to objects
        +get(key) Option~Cow~
        +list(prefix) Vec~String~
        +prefetch(keys) (advisory)
        +require(key) Cow (provided)
        +list_children(prefix) (provided, #708)
        +unfetched(keys) (provided, #1124)
        +object_size(key) (provided, #1123)
        +get_range(key, range) (provided, #1123)
        +unfetched_ranges(wanted) (provided, #1123)
        +findings() (provided, #2338)
        +range_origin(key) (provided, #2375)
    }

    class ArraySource {
        <<trait, #658>>
        named arrays, read by region
        +group() Group
        +read_region(array, region) raw
        +read_region_physical(array, region) (provided)
        +stated_placement(array, y, x) (provided, #1980)
        +unpacking(array, region) (provided, #1980)
    }

    ByteSource <|.. Vec
    ByteSource <|.. Addressed
    ByteSource <|.. Watched
    ByteSource <|.. FileSource
    ObjectSource <|.. MemoryObjects
    ObjectSource <|.. PrefetchedObjects
    ObjectSource <|.. KerchunkObjects
    ObjectSource <|.. DirectoryObjects
    ObjectSource <|.. ZipObjects
    ArraySource <|.. ZarrStore
    ArraySource <|.. NetcdfArrays
    ArraySource <|.. GeoTiffArrays
    ZarrStore ..> ObjectSource : reads through

    class GribDecode {
        <<trait, #2065>>
        one GRIB message to values or coordinates
        +decode(request) GribDecoded
    }
    GribDecode <|.. KerchunkGrib
    ZarrStore ..> GribDecode : kerchunk grib chunks
```

## Fetch planning

`Manifest` reads a cloud-native manifest and returns a chunk plan: which bytes
a host should fetch, and which chunk or message each range is
([ADR-0005](../decisions/0005-byte-access-and-the-remote-seam.md) decision 5,
#461; [ADR-0010](../decisions/0010-a-common-array-model-and-containers-as-drivers.md)
decision 4, #685). Like `ByteSource` it does not dispatch on a code inside a
file — it dispatches on which convention the *producer* publishes. `items()` is
the plan, and each `PlanItem` carries an `Address` beside its range: a message
and the field within it, or a chunk of an array by its grid index. `messages()`
is a provided method that collapses a message's fields onto one fetch, and it
recognizes them by address rather than by range, so two chunks a reference
document points at the same bytes stay two chunks.

The two GRIB dialects differ in what they promise rather than in what they are
for: a wgrib2 `.idx` states an offset per message and no length, so its last
range is open-ended, while an ECMWF `.index` states both. Both are also
`MessageManifest`, the extension trait that answers a `Query` over parameters
and levels — which is GRIB's promise, not a manifest's.

`fieldglass-fetchplan` depends on no GRIB crate, so resolving a sidecar's
`TMP` / `2 m above ground` to WMO codes — which needs the NCEP table in
`fieldglass-grib2` (#426) — is the second seam here. `NoResolver` is the
implementer for a purely syntactic query, and is what keeps the crate testable
without a table. `TableResolver` is the real one, in `fieldglass` under the
`fetchplan` feature: the parameter tables answer *codes to name*, so it inverts
them once into an index rather than scanning per record.

The [kerchunk](https://fsspec.github.io/kerchunk/spec.html) dialect landed with #660, and since #685 `KerchunkRefs` is a
`Manifest` and nothing more. A reference document names chunks of arrays
spread over as many objects as it likes and has no parameter to match, so a
request there is an index (`chunk_at`), and its plan names each ranged entry by
reading the key back through the array's own encoding
(`ChunkKeyEncoding::index_of`, in `core` beside the spelling it inverts). The
trait no longer carries the two promises that kept it out: `key()` is a method
on the two sidecar types, each of which describes one object, and the query is
`MessageManifest`'s.

```mermaid
classDiagram
    class Manifest {
        <<trait>>
    }
    class MessageManifest {
        <<trait>>
    }
    class ParameterResolver {
        <<trait>>
    }

    Manifest <|-- MessageManifest
    Manifest <|.. Wgrib2Idx
    Manifest <|.. EcmwfIndex
    Manifest <|.. KerchunkRefs
    MessageManifest <|.. Wgrib2Idx
    MessageManifest <|.. EcmwfIndex
    ParameterResolver <|.. NoResolver
    ParameterResolver <|.. TableResolver
```

## GRIB1 packing

The [BDS flag byte](https://www.nco.ncep.noaa.gov/pmb/docs/on388/table11.html) names the packing. `decoder_for` matches it to one
`Grib1Packing` implementer, which unpacks the bit-stream into the common field
of values. Each implementer is one packing the decoder understands (GRIB2's
equivalent set is the README "packing modes" table).

The seam is internal, not an extension point: `decoder_for` is a closed
if/return chain over the flag bits inside `fieldglass-grib1`, and nothing
accepts a decoder from outside the crate. What the trait buys is that each
packing is a separate type with a separate test, and that adding one is a new
module plus a branch there rather than another case threaded through the shared
decode path.

```mermaid
classDiagram
    class Grib1Packing {
        <<trait>>
    }
    Grib1Packing <|.. SimplePacking
    Grib1Packing <|.. ComplexPacking
    Grib1Packing <|.. IeeePacking
    Grib1Packing <|.. MatrixPacking
    Grib1Packing <|.. SphericalPacking
```

## AEC sample sink

`fieldglass_aec::decode` hands decoded [CCSDS 121.0](https://public.ccsds.org/Pubs/121x0b3.pdf) samples to a `Sink`, one
block or one run of zero blocks per call, so a consumer converts them straight
into its own output instead of re-parsing a byte buffer
([ADR-0012](../decisions/0012-own-the-aec-decoder.md) decision 7). The seam is
`&mut dyn Sink`, so the wasm bundle carries one copy of the kernel. There are
four implementers. The crate's own `ByteSink`, behind `decode_to_bytes`, writes
libaec's byte layout. Its `SzSink`, behind `sz::decompress`, drops szip pad
samples and scatters byte planes by index (and hands the rest to a
`ByteSink`); `Capped` sits in front of it and forwards only the samples up
to the last pixel, so the szip layer can read a 32- or 64-bit stream to its
end and check nothing is left over (#794). `fieldglass-grib2`'s `ScaleSink`
takes each sample as its n-bit pattern and scales it straight into the
`Vec<f64>` a [5.42](https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp5-42.shtml) decode returns (ADR-0012 decision 5).

```mermaid
classDiagram
    class Sink {
        <<trait>>
        samples(block)
        repeat(value, count)
    }
    Sink <|.. ByteSink
    Sink <|.. ScaleSink
    Sink <|.. SzSink
    Sink <|.. Capped
```

## Projection and warp

`warp` reprojects a decoded field onto an output raster. Each `TargetProjection`
prepares a `PreparedTarget`, and a `PreparedTarget` is a `ForwardMap`: it turns
an output pixel back into a source lat/lon to sample. `PlanarGridProjector` runs
the inverse for native grids, mapping a lat/lon into a row and column. Overlays
reuse the `ForwardMap` seam through `SourceOverlayTarget`.

The implementers and the traits they satisfy:

```mermaid
classDiagram
    class TargetProjection {
        <<trait>>
    }
    class PreparedTarget {
        <<trait>>
    }
    class ForwardMap {
        <<trait>>
    }
    class PlanarGridProjector {
        <<trait>>
    }

    TargetProjection <|.. WebMercator
    TargetProjection <|.. Orthographic
    TargetProjection <|.. PolarStereographic
    TargetProjection <|.. Mollweide
    TargetProjection <|.. Robinson
    TargetProjection <|.. EqualEarth
    TargetProjection <|.. TargetRaster

    PreparedTarget <|.. WebMercatorPrepared
    PreparedTarget <|.. OrthographicPrepared
    PreparedTarget <|.. PolarStereographicPrepared
    PreparedTarget <|.. MollweidePrepared
    PreparedTarget <|.. RobinsonPrepared
    PreparedTarget <|.. EqualEarthPrepared
    PreparedTarget <|.. EquirectPrepared

    ForwardMap <|.. WebMercatorPrepared
    ForwardMap <|.. OrthographicPrepared
    ForwardMap <|.. PolarStereographicPrepared
    ForwardMap <|.. MollweidePrepared
    ForwardMap <|.. RobinsonPrepared
    ForwardMap <|.. EqualEarthPrepared
    ForwardMap <|.. EquirectPrepared
    ForwardMap <|.. SourceOverlayTarget

    PlanarGridProjector <|.. LambertProjector
    PlanarGridProjector <|.. PolarStereoProjector
    PlanarGridProjector <|.. TransverseMercatorProjector
    PlanarGridProjector <|.. LambertAzimuthalProjector

    PreparedTarget --|> ForwardMap : requires (supertrait)
```

The call order, where `prepare()` runs once per raster and `forward()` once per
output pixel:

```mermaid
sequenceDiagram
    participant W as warp
    participant P as TargetProjection
    participant T as PreparedTarget<br/>(: ForwardMap)
    participant F as decoded field
    W->>P: prepare()
    P-->>W: PreparedTarget
    loop each output pixel
        W->>T: forward(x, y)
        T-->>W: source lat/lon
        W->>F: sample(lat/lon)
        F-->>W: value
    end
```

`WarpPlan` splits that loop at the sample (#1233). `WarpPlan::new` runs the
first two steps for every pixel and keeps the source cell each one reads;
`WarpPlan::sample` runs the last over any field on that grid, and paints what
`warp` paints for it, bit for bit. `fieldglass::WarpMemo` keeps the last plan
for a host that keeps state between draws, so the Node addon repaints a color
change, or another field on the same grid, without the inverse map.

> Authoritative source for the realizations above:
> `grep -rE 'impl( <[^>]+>)? [A-Za-z0-9_]+ for [A-Za-z0-9_]+' crates/*/src`.
> If that set changes, this file is stale; see `README.md` in this directory
> for the drift check.
