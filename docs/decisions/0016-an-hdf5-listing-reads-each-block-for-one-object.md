# 0016 — An HDF5 listing reads each block for one object

**Status:** Accepted (2026-10-11). Answers #921. Widens decision 1 of
[ADR-0014](0014-hdf5-group-names-are-held-to-their-heap.md) from one group to
the whole listing. Decision 5 added for #997, and decision 2's B-tree rows split by role for #1005 (2026-10-11). Decision 3 gains a global-heap object's unique index for #1557 (2026-11-02). Decision 4 gains the string-text caps, and decision 5's oversized dense attribute is reported rather than skipped, for #1569 (2026-11-02). Decision 4's global-heap object budget is counted per collection again for `DIMENSION_LIST` references, as in 0.6.0, for #1698 (2026-11-04). Decision 6 reads a float past an offset or precision that runs off its element, or past byte-order bit 6 before version 3, with a finding, for #2413 (2026-12-24). Decision 6 widened to object headers, attribute storage and data layouts, decision 1 to filtered heap blocks and to chunks checked before they are read, for #2403 (2026-12-24).

## Context

ADR-0014 (#901), with #895 and #899, claims each block one structure reads (an
object header's chunks, one group's B-tree nodes, `SNOD`s and names, one
heap's objects) and refuses a second claim. Those claims did not span the
objects of a listing. A block that many objects named was read and copied once
per object, so the cost grew with the number of objects times the block:

| Shape (fixture in `crates/fieldglass-netcdf/tests/fixtures/`) | Before, release build |
| --- | --- |
| 256 headers continuing into one 256 KiB chunk (`hdf5_shared_continuation.h5`) | listed at 67 MB, the header memo full |
| 256 datasets whose Attribute Info names one dense store of 64 × 3 KB (`hdf5_shared_attribute_storage.h5`) | resolved at 103 MB; 403 MB at 4× the objects |
| 256 groups whose Link Info names one dense store of 64 links (`hdf5_shared_link_storage.h5`) | 16,449 objects listed at 36 MB |
| 128 groups sharing the root's local heap, each naming its 60,000-character name (`hdf5_shared_local_heap.h5`) | resolved at 25 MB; 92 MB at 4× |

A deep chain of nested groups had the same shape in its own memory: each level
held a copy of the path above it, O(depth²) bytes (600 groups of 200-character
names, 62 MB; 2,400 groups, 590 MB).

### What the specification and libhdf5 say

The specification implies one owner for each of these blocks without
forbidding a second. The Attribute Info and Link Info messages give the
address of "the fractal heap" storing the object's dense attributes or links,
and a group's link names are in "the group's local heap" ([HDF5 File Format
Specification version 3](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html), ["Attribute Info Message"](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsubsec_fmt3_dataobject_hdr_msg_attrinfo), ["Link Info Message"](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsubsec_fmt3_dataobject_hdr_msg_linkinfo),
["Local Heaps"](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsec_fmt3_infra_localheap)). An object header's continuation chunks belong to that header.
No writer shares any of them.

Measured with libhdf5 2.0.0 (h5py 3.16.0), the builder being
`tools/build_hdf5_shared_block_fixtures.py`:

| Fixture | libhdf5 |
| --- | --- |
| `hdf5_shared_continuation.h5` | opens the first dataset, refuses the second ("incorrect number of chunks after deserializing object header chunk") |
| `hdf5_shared_attribute_storage.h5` | lists the 64 shared attributes on every dataset |
| `hdf5_shared_link_storage.h5` | lists the 64 shared members of every group |
| `hdf5_shared_local_heap.h5` | lists every group's one member |

## Decision

1. **A whole-file listing claims every block it reads, across all its objects,
   and refuses a second claim** (`Listing` in
   `crates/fieldglass-netcdf/src/hdf5.rs`, one `ClaimedRanges` of file ranges).
   The group walk claims object-header chunks (chunk 0 and each continuation,
   v1 and v2), each group's local heap and its data segment, group B-tree v1
   nodes and `SNOD`s, and for dense links the fractal-heap header, the B-tree
   v2 header and nodes and any huge objects. Metadata resolution claims every
   object's dense attribute storage the same way. One claim set spans all
   these structure families, so a block of one family overlapping another's
   is refused too. Fractal-heap direct and indirect blocks need no claim:
   each carries a back-pointer to its one heap (ADR-0013's amendment, #888).
   A filtered direct block is the exception and is claimed before it is
   decoded (#2403): its back-pointer is inside the compressed bytes, so a
   second name for it would decode it again before the check could run.

   Each object-header chunk is checked against the claims before it is
   read, not after, so a header that continues into a block already read
   reads none of it (#2403). A header that does not read claims nothing:
   claimed, a continuation that wrongly names a sound object's header would
   leave that object out too. What such headers read is counted instead,
   and past 64 MiB, four times the most one header may hold, the listing is
   refused. A block many damaged headers name is read a bounded number of
   times. The refusal says what the headers read so far were (#2489,
   #2472). When one was damaged, so is the file: the refusal is a parse
   error, and when others were past what this reader holds of one header
   (decision 6) it names both. Only the headers read before the bound is
   met count, so the order of the headers matters: the refusal is damage
   when a damaged header is read before the bound is met, whether headers
   past the limit come before or after it. Five headers past the limit meet
   the bound on their own, so a damaged one after them is never read, and
   the file is refused as one that may be fine or damaged. When none
   was damaged, some were past that limit, which a valid file can be
   (libhdf5 spreads a version-1 header over many chunks when attributes are
   added over many sessions, and such headers read up to 16 MiB each before
   the cap stops them) and so can a damaged size field. The refusal is then
   `ArrayError::ListingMayBeTooLarge`, code `unsupported`, which says the
   file may be fine or damaged.
2. **Refusing shared dense attribute and link stores and shared local heaps
   is a known divergence from libhdf5**, which reads them. Unlike ADR-0014's
   shared name, these files break no rule the specification states; this is a
   robustness policy, because reading the shared block once per object is what
   makes a small file expensive and no writer produces one. The shared
   continuation chunk is **not** a divergence: libhdf5 refuses it too.

   Because the file is valid, the refusal is **not** a parse error (#987). It
   is `ArrayError::SharedStorage`, which says the file is fine and reaches a
   host as `unsupported`, as decision 4 does for a listing past its cap.
   `ClaimedRanges::claim_store` raises it when a store claim repeats the exact
   block an earlier store claim of the same kind holds. A B-tree v2 header's
   kind is the role it is read in (`heap::BTreeRole`: a heap's huge-object
   index, an attribute index, a link index), and its type is checked against
   that role before the claim (#1005). libhdf5 checks a v2 B-tree's type when
   it opens one, so one tree named in two roles is corrupt, not shared. A
   fractal heap has no type and libhdf5 opens it for any role, so its header's
   kind is the same in every role. The claims are classed so:

   | Claim | Class |
   | --- | --- |
   | fractal-heap header claimed again, in any role | `SharedStorage`, "dense attribute or link store" |
   | B-tree v2 header (a dense attribute or link index, or a heap's huge-object index) claimed again in the same role | `SharedStorage`, "dense attribute or link store" |
   | B-tree v2 header claimed again in another role, or whose type its role cannot read | `Parse` |
   | local heap header or data segment claimed again | `SharedStorage`, "local heap" |
   | object-header chunk, B-tree v1 node, `SNOD`, group member name, B-tree v2 node, huge or managed heap object, filtered direct block | `Parse`: the specification or libhdf5 treats a second name for these as corrupt (ADR-0014). In an object's header or attribute storage it leaves that object out (decision 6) |
   | a store claim that overlaps anything but an identical earlier claim of the same kind (a local heap header laid on another heap's data segment is corrupt) | `Parse` |
3. **Exempt:** an object reached by two hard links is one object. Its header
   chunks are claimed on its first visit, and resolution describes it once and
   lists it under each name. A global-heap collection is legitimately shared
   (netCDF-C puts many variables' `DIMENSION_LIST` references in one), so
   many lookups reading one collection are not a second claim. Each
   collection is scanned once per resolution, every lookup answering as a
   fresh scan would; a collection whose header lies inside one already read
   is refused (#1549), since libhdf5 allocates each collection its own block.
   Within a collection each object's index is unique (Global Heap: "Each
   object has a unique identification number within a collection"), so a
   lookup whose index two objects carry, within the part of the run read, is
   refused (#1557). A run cut short, at a malformed object or past the
   object budget below, is not read past, so a repeat beyond the stop goes
   unseen. This is a known divergence from libhdf5 2.0.0, which reads the
   last of them; a repeat of another index does not refuse the lookup.
4. **A listing's own size is a policy cap, reported as such.** The group walk
   keeps one path buffer, so a chain costs its path once. The listing holds at
   most 1,048,576 objects (or links in one group) and 64 MiB of path-qualified
   names. A valid file can pass either, so passing one is
   `ArrayError::ListingTooLarge`, which says the file is fine and reaches a
   host as `unsupported`, as #847, #942 and #970 report a valid file asked for
   too much. The 1,048,576 global-heap object headers that one resolution's
   string attributes, and separately its `DIMENSION_LIST` references, scan
   are such a cap too (a collection both refer into is scanned once by
   each): a lookup the budget leaves unanswered is `ListingTooLarge`, so a
   string attribute it cuts is reported with the variable that lacks it
   (#1556), while a malformed object stays a parse error. The two count it
   differently. The string attributes share it across every collection they
   read, which bounds their memo; one past it is named, not dropped, and
   0.6.0 read none. The `DIMENSION_LIST` references count it in each
   collection on its own, as 0.6.0 did, since a lookup past it fails the
   file (#1698): libhdf5 2.0.0 grows a collection to 64 KiB, and a file
   whose references sit in 400 collections of string data passed the shared
   count, though 0.6.0 opened it. A collection holds at most 65,535 objects
   with distinct indices, so only one whose indices repeat reaches the
   budget. What bounds the headers those lookups scan together is a count:
   no two collections one resolution reads overlap, since a block that
   overlaps one already read, either way round, is refused along with it
   (`claim` in `global_heap.rs`, #1549, #1695), and every object header is
   at least 16 bytes of one collection's block, so at most one header is
   scanned per 16 bytes of the file, each collection once. The string
   attribute text one resolution keeps, 16 MiB (`MAX_METADATA_BYTES`,
   #1549), and the string bytes it reads from the global heap, 64 MiB
   (`MAX_TEXT_READ`, #1569), are policy caps too. An attribute left out
   is refunded its text (#1568) but not its reads, so the second bounds what
   the first's refunds would let a file read again and again. Each string is
   checked against its heap ID and charged to both before any of it is read.
   A string whose heap ID is damaged is reported the same way, as damage
   rather than a cap. `MAX_BTREE_NODES` (4,096 group B-tree node visits) was
   left a parse error here, as the guard on a cyclic tree; claims now catch
   a cycle, and a valid group with a small `K` can pass it, so since #2489
   it is a limit (decision 7).

   **Which caps say the file is fine** (#2472). `ListingTooLarge` says "The
   file itself is fine." It is kept for counts of objects the listing found
   and read, on a file whose structure parsed: the 1,048,576 objects, links
   in one group and symbol-table nodes in one group, the 64 MiB of
   path-qualified names, and the global-heap object budget. A cap on a
   length or count that one field of the file states is
   `ListingMayBeTooLarge`, which says the file may be fine or damaged,
   because a damaged field reads the same as a large valid one: the string
   attribute text and read budgets above, the shared-message budgets, and
   every cap in decisions 5 and 7.

   The read path follows the same line (#2508). Its caps are all met at a
   size the file states: a variable's or a region's values, a chunk's
   decoded or stored size, a zstd frame's window, and the chunk B-tree's
   nodes named and chunks or an array index's chunk grid. So
   `VariableTooLarge`, `FieldTooLarge`, `ChunkTooLarge`,
   `StoredChunkTooLarge` and `WindowTooLarge` say the file may be fine or
   damaged, and the chunk index caps, which were parse errors, are
   `ListingMayBeTooLarge`. Each index first runs the cheap checks that can
   show damage, those not sized by the grid: a Fixed Array's entry count
   must match its grid, its entries lie in the file and, past the cap, its
   data block begin as one; an implicit index's chunks lie in the file; an
   extensible array's grid fit the elements its header allows and its
   index block be sound. Only then is the grid held to the cap, and the
   refusal names the count the file states. The checks sized by the grid,
   a Fixed Array data block's checksum and an extensible array's data and
   secondary blocks, run after it. A cycle in a chunk B-tree cannot by itself drive the walk to the
   visit cap: each node is read once, and a revisit at the wrong level is
   refused as damage.

5. **One metadata structure is read in at most 16 MiB** (#997). Claims stop a
   block being read twice; they do not bound one read. An object header's
   chunks, a fractal-heap object and a global-heap object are each read whole
   at a length the file states, and over a source read by range (#950) that
   length is bounded only by the size the host declares, so one field could
   ask for gigabytes. Each is now checked before the read against
   `MAX_METADATA_BYTES` (16 MiB, the classic header's `MAX_HEADER_BYTES`), in
   `crates/fieldglass-netcdf/src/hdf5/source.rs`:

   | Structure | Counted | Largest in the corpus | Why 16 MiB leaves room |
   | --- | --- | --- | --- |
   | object header | every chunk, prefix included: the v1 header size, the v2 chunk-0 size, each continuation | 2,163 bytes (a v2 chunk 0 in `samples/oisst.nc`); 1,792 in a v1 header | libhdf5 keeps a message under 64 KiB (`H5O_MESG_MAX_SIZE`) and sizes a new chunk to the message it adds (`H5O__alloc_new_chunk`); 16 MiB is 256 maximal messages |
   | fractal-heap object | a managed object, and a huge object's stored and decoded length | 70,025 bytes (`hdf5_huge_only_heaps.h5`); 5,629 from netCDF-C | in a NetCDF-4 file each is one dense attribute or link; a classic file's whole header is held to the same 16 MiB |
   | global-heap object | the one object a lookup reads; objects scanned past are skipped, not read | 8 bytes: every `DIMENSION_LIST` entry in the fixtures and `samples/` | libhdf5 sizes a collection to the object it is made for (`H5HG_insert`), so the format sets no ceiling |

   The largest values were measured by opening every committed NetCDF-4 and
   HDF5 fixture and the five NetCDF-4 files `tools/fetch_samples.sh` puts in
   `samples/`. A filtered fractal-heap direct block keeps its 64 MiB ceiling,
   now on its stored size as well as its decoded one. A header, huge-object
   or global-heap length is charged before it is narrowed to `usize`, so the
   refusal is the same on a 32-bit target.

   Every length is checked to end inside the file before it meets a cap
   (#1017): a header chunk, a heap object or block, a filtered chunk. Over a
   buffer the end of the file is the buffer's, so a length past it is a
   parse error, a corrupt file, and only a well-formed structure in the file
   can be refused as too large. Over a source read by range the end of the
   file is the size the host declares, and a well-formed oversized length
   still meets the cap.

   Where a filter pipeline stands between the stored bytes and a capped
   decoded size, the stored size may pass the cap by what the filters that
   ran can add to an object of the decoded size, and never by more than the
   cap again (#1016, `FilterPipeline::stored_limit`): fletcher32 adds its
   4-byte checksum, deflate at most zlib's `deflateBound` for any parameters
   (about an eighth, [RFC 1951](https://www.rfc-editor.org/rfc/rfc1951.html) §3.2.6; zlib's stored blocks on data that does
   not compress add 5 bytes per 65,535, §3.2.4), zstd `ZSTD_COMPRESSBOUND`
   (about 1/256), and szip what its parameters allow. This holds for a
   filtered chunk, a filtered heap block and a filtered huge heap object,
   and for what a codec may decode to behind those filters (ADR-0012
   decision 6), so a 256 MiB chunk under fletcher32 and deflate, the order
   netCDF-C writes, decodes as well as being read. Twice the cap holds every
   file libhdf5 writes: its szip never picks a scanline shorter than a block,
   which keeps a stream under twice its input, and the filter is optional, so
   a chunk szip would grow is stored unfiltered. Only an szip from a writer
   outside libhdf5's limits, up to 33 times, can pass it, and is refused as
   too large.

   libhdf5 lets a heap declare direct blocks of up to 2 GiB
   (`H5HF_MAX_DIRECT_SIZE_LIMIT`), and nothing in the format bounds a header
   chunk or a global-heap object, so a valid file can pass each cap. What
   passing one costs depends on what the structure is:

   - **One dense attribute or link** (a fractal-heap object) is left out, and
     the file kept: the listing goes on without it. One oversized attribute
     would otherwise make the whole file unreadable, even from a buffer in
     memory. Only a well-formed object is left out: it is checked to lie in
     the file and claimed before its size is, so one past the end of the
     file, or a second record naming one already claimed, is still a parse
     error, as before. Since #1569 a variable's attribute left out this way
     is reported as one attribute not read, as decision 4 reports a string
     attribute a cap cuts. The variable stays listed without it (#1681), as
     0.6.0 promised that only a dataset whose datatype is outside the
     decoded subset is left out, and `AttributesNotRead` names the loss
     beside it (#1604). Between #1569 and #1681 a variable that lost
     anything but descriptive text (`long_name`, `title`, `description`,
     `comment`, `history`, `source`, `references`, `institution`, or a name
     starting `note`) was left out instead, which broke that promise in a
     patch release. A lost `DIMENSION_LIST` leaves its variable on
     anonymous `phony_dim_N` axes, as it did in 0.6.0, and a lost `calendar`
     or `units` reads as if the file had none, so the note beside the
     variable is what says otherwise. An attribute left out past this cap
     is counted, not named, since its name is in the part not read. A
     global attribute left out is named in the same report; a link left
     out is still dropped without one.
   - **Structure the listing stands on** is refused as
     `ArrayError::ListingMayBeTooLarge` (`ListingTooLarge` before #2472),
     as in decision 4: an object header, which
     holds a dataset's layout and its compact attributes together; a
     global-heap object, the `DIMENSION_LIST` references a lookup resolves;
     and a filtered heap block, which holds many objects. The filtered block
     past 64 MiB was a parse error before.

   Two data-chunk reads are sized by fields the file states, and both are now
   checked before the chunk is planned or read. An unfiltered chunk is held to
   its own chunk's size (a parse error, refused after the read before). A
   filtered chunk's stored size, up to 4 GiB in a B-tree key, is held to the
   256 MiB decoded-chunk ceiling of #970 grown by its pipeline as above, as
   `ArrayError::StoredChunkTooLarge`. A chunk at the ceiling is stored past
   it when a filter grows it, as fletcher32 always does, so the ceiling alone
   refused valid files libhdf5 reads (#1016). A contiguous dataset's region
   is checked to end inside the file before its run list and output buffer
   are built: both are bounded only by the field cap, so a 2.7 KB file
   declaring 8,192 × 8,191 float32 values held 268 MB before its first read
   found the data missing (`crates/fieldglass/tests/contiguous_past_the_file.rs`,
   through the reader and `Session`; it now holds under 4 MiB).

The evidence is the fixtures above, their `NOTICE.md` entry and
`crates/fieldglass-netcdf/tests/hdf5_shared_blocks.rs`, which checks each
refusal, how often the shared block is read and the listing's peak heap, that
the hard-linked `hdf5_hard_linked_dense_attributes.h5` lists both names, and
that `hdf5_deep_group_chain_past_name_cap.h5` is refused as too large rather
than corrupt (also through `Session` in
`crates/fieldglass/tests/hdf5_listing_cap.rs`).

For decision 5, `declared_tests` in `crates/fieldglass-netcdf/src/hdf5.rs` rewrites
one length field of a committed fixture to claim gigabytes (a v1 header size, a
v1 and a v2 continuation, a v2 chunk-0 size, a global-heap object, an
unfiltered and a filtered chunk's B-tree key) and opens it through
`NetcdfReader::from_source` over `fieldglass_core::testing::Declared`, a source
that holds the file and declares a terabyte. Each is refused with no read
longer than 64 KiB; before the change each asked for the gigabytes in one read.
The same tests rewrite huge-object index records: `netcdf4_huge_attributes.nc`
opens, drops its oversized global, and lists `t`, which holds the other,
without it, naming one attribute not read beside it (#1681); with `t`'s
`DIMENSION_LIST` record pointed at one of them and the `comment` record
taken out of the index, `t` is listed on `phony_dim_0` and named the same
way;
`hdf5_huge_link_name.h5` resolves without its oversized link. Before the
change each file was refused. With the `comment` record left in, two records
name one object and the listing is a parse error; an oversized object past
the end of a buffer is a parse error too, not skipped. The managed-object
and filtered-block caps are checked in `heap.rs`. Opened from a buffer, each
rewritten header and chunk length runs past the end of the file and is a
parse error (#1017). A `float64` chunk cut to exactly 256 MiB and stored 4
bytes past it under fletcher32, or 20,491 bytes past it under deflate on data
that does not compress, reaches the read; a byte past what its filter can add
is too large (#1016).

6. **Damage is the smallest thing that holds it, and is named** (#2331).
   A dataset whose dataspace or datatype message does not parse is left
   out, listed as `UnreadableMetadata` with the reason, and the rest of the
   file is listed, as libhdf5 opens every other object. An attribute whose
   message, datatype, dataspace or value does not parse is left out of its
   object alone and named in the object's note. The structures the whole
   file depends on still fail it: the superblock, its extension and the
   shared message table it locates (read when the listing starts, since
   libhdf5 refuses the file for them), and the root group. A message in the shared message heap is one message, and
   damage to it leaves out only the objects that share it, as libhdf5
   refuses only those. So does a heap message in a file whose extension
   holds no table message, or that has no extension: libhdf5 opens it and
   refuses each object that shares through the heap. Whether the superblock
   locates an extension comes from the probe's first read, so a file with
   none pays no request for the check. That read takes the whole of a
   version-2 or -3 superblock, and the probe verifies its checksum and
   refuses a size of offsets or lengths HDF5 does not use, and in version 0
   or 1 a zero group B-tree K (#2462): before,
   a damaged superblock was read as valid and every object below it was
   left out as damaged. The root group and extension addresses the walk
   follows are taken from that same read, not read again, so they are the
   ones the checksum covered even when the source changes between requests
   (#2494).

   **An object whose header, attribute storage or data layout is damaged is
   left out the same way** (#2403, owner decision of 2026-12-24), by its
   path, as libhdf5 refuses only that object. For the header, that is a bad
   signature, version or checksum, a message that overruns its chunk, a
   continuation that is out of the file or in a block already read. Only the header says what
   kind of object it is, so its reason calls it an object, and says that if
   it was a group nothing in it is listed.

   **A header past the 16 MiB this reader holds of one (decision 5), or
   past the 4,096 chunks or 65,536 messages it holds of one (decision 7),
   leaves its object out as unsupported, not damaged, and the file
   opens.** Its reason says the file may be fine or damaged (#2472), since
   a damaged size or continuation reads the same. Such a
   header can be valid: a version-1 header keeps every attribute in it, and
   h5py with `libver="earliest"` writes one of 300 compact 60 KB
   attributes, about 18 MB, which libhdf5 reads back whole. So decision 5's
   table understates what libhdf5 writes; the cap stays, as the most one
   header may cost, and reading such a header is a known divergence from
   libhdf5. Before #2403 it refused the whole file as too large to list. The
   root group's header past the cap still does, as the file's own. The case
   is built in code in
   `a_valid_header_past_what_this_reader_holds_leaves_its_object_out_unsupported`
   (`crates/fieldglass/tests/damaged_object_left_out.rs`).

   A nested group whose links do not
   read is left out with all it holds. Damage to an object's attribute
   storage (its Attribute Info message, the dense attributes' fractal heap
   or name B-tree) leaves the object out rather than reading it without its
   attributes, as libhdf5 does: a lost `scale_factor`, `add_offset` or
   `_FillValue` would draw plausible but wrong values. A header with a data
   layout and no dataspace is a damaged dataset, not a named datatype. A
   data layout that does not hold its dataset is damage found at listing,
   not on read: a chunk rank or element size other than the dataspace's and
   datatype's, less compact data than the dataset needs, and contiguous storage smaller
   than the dataset. The 4,588-case framing sweep, with h5py as the oracle,
   is in the fixtures' `NOTICE.md` ("Damaged object headers").

   **Contiguous storage smaller than its dataspace is a known divergence
   from libhdf5 2.0.0**, which ignores the layout's size field and reads
   the values the dataspace asks for from the address, including bytes past
   the storage. The specification gives the field as "the size allocated
   to store the raw data, in bytes" (4.0, IV.A.3.i), so Fieldglass leaves
   the dataset out rather than read past it. The cases are in the fixtures'
   `NOTICE.md`, checked by `a_layout_that_does_not_hold_its_dataset_leaves_it_out`
   (`crates/fieldglass/tests/damaged_object_left_out.rs`).

   **An extension header or table message in a version above the newest is
   a known divergence from libhdf5 2.0.0, in both directions.** It fails
   the file on extension header version 3 and opens every object on table
   message version 1. Fieldglass opens the file and leaves out each object
   that shares through the table as unsupported, the rule for any newer
   version (#1061). The cases are in the fixtures' `NOTICE.md`, checked by
   `a_newer_superblock_extension_or_table_leaves_its_sharing_datasets_unsupported`
   (`crates/fieldglass-netcdf/tests/hdf5_shared_messages.rs`).

   **What counts as damage to a dataspace or a numeric datatype** (#2399)
   is what the format rules out, not what this build doesn't read. A
   dataspace whose current extent passes a maximum other than unlimited is
   damage (HDF5 file format specification 4.0, IV.A.3.b). So is an integer
   or float whose fields break IV.A.3.d: an integer's bits outside its
   element, a float's sign, exponent or mantissa outside the element or
   overlapping, and a mantissa normalization or byte order the format
   reserves. libhdf5 refuses each when it decodes the message. An exponent
   or mantissa of 0 bits is damage too, but there the format sets no lower
   bound and this follows libhdf5, which refuses it. A type that
   keeps to those rules and is not one this build reads, such as an 8-bit
   float or a 3-byte integer, is declined as unsupported, and the line is
   checked first, so a damaged type is never named by its width.

   **libhdf5's unused-bits check is not followed, as a known divergence.**
   It refuses a numeric type whose unused bits are more than half its
   element, which is an integrity heuristic of the library and not a rule
   of the format; Fieldglass declines such a type. A float whose bit offset
   or precision runs past its element is not damage either, though the
   format places the value "within the datatype" and libhdf5 checks neither
   field: the sign, exponent and mantissa locations still place the value
   unambiguously, and h5py reads such a float to the correct values.
   Fieldglass reads it through those locations, at offset 0 with the
   element's width, and lists a `repaired` finding,
   `hdf5.datatype.float-bits` (#2413). So it does for byte-order bit 6 set
   in a datatype message before version 3, which first defines the bit:
   libhdf5 ignores it there and takes the order from bit 0, and Fieldglass
   does the same, with the finding `hdf5.datatype.float-byte-order`. Both
   repairs are made for a dataset and for an attribute, on a variable or a
   group, and each one is a finding naming the attribute, at its variable
   when it has one. An attribute's type has to be read the same way as
   its variable's: a `_FillValue` or `scale_factor` declined beside a
   repaired variable would leave the variable read unmasked and unscaled,
   without a word. Neither checks the bits the format reserves as zero. The cases and a single-byte sweep with h5py as
   the oracle are in the fixtures' `NOTICE.md` ("Damaged dataset and
   attribute headers").

   **Reading an object's other attributes past a damaged one is a known
   divergence from libhdf5 2.0.0**, which refuses to iterate any attribute
   of that object. Each attribute message stands on its own (HDF5 file
   format specification 4.0, IV.A.3.m "The Attribute Message": its name,
   datatype, dataspace and value are all in the message), so one that does
   not parse says nothing of the others. The case is the patched
   `hdf5_no_userblock_earliest.h5` in the fixtures' `NOTICE.md` ("Damaged
   dataset and attribute headers"), checked by
   `an_attribute_whose_type_or_value_is_damaged_is_named`
   (`crates/fieldglass/tests/damaged_dataset_header.rs`).

7. **A guard a valid file can pass is a limit, not damage** (#2489). These
   were parse errors, so an object past one was left out as damaged. Each is
   now `ArrayError::ListingMayBeTooLarge`, code `unsupported`, and an object
   header, a nested group's links or a dataset's attribute storage past one
   leaves that object out as unsupported, with a reason that says the file
   may be fine or damaged:

   | Guard | Limit | Why a valid file can pass it |
   | --- | ---: | --- |
   | chunks in one object header, chunk 0 included | 4,096 | libhdf5 adds a chunk each time a message no longer fits; h5py reads a header of 5,000 |
   | messages in one object header, either version | 65,536 | a version-2 header states no count; a version-1 header's two-byte count wraps, and libhdf5 writes and reads one of 66,000 attributes (it checks the count only under `H5_STRICT_FORMAT_CHECKS`) |
   | records in one version-2 B-tree | 1,048,576 | the format counts them in eight bytes |
   | bytes in one version-2 B-tree node | 1 MiB | the format states it in four bytes; h5py reads a node of 1 MiB and a byte |
   | levels in one version-2 B-tree | 32 | the format states it in two bytes |
   | columns in a fractal heap's doubling table, a power of two | 1,024 | the format states it in two bytes, so up to 32,768 |
   | levels of indirect blocks in one fractal heap | 24 | a heap large enough nests deeper |
   | doubling-table entries in one fractal heap | 1,048,576 | a heap that large is valid |
   | bytes of decoded or checksummed blocks in one fractal heap | 256 MiB | more than 4,096 of libhdf5's default 64 KiB blocks are valid; the shared-message heaps one listing reads share one such limit (#2584) |
   | B-tree nodes in one group's symbol table | 4,096 | a group with a small `K` needs more |
   | bytes in one link name | 64 KiB | the format puts no ceiling on a name |
   | attributes in one object | 1,048,576 | an object may hold more |

   The same guards still refuse what no valid file has, as damage: a B-tree
   node stating more records than its size holds, a table width that is
   zero or not a power of two, a root B-tree node that runs past the end of
   the file, and a link name that runs off the end of its heap or of the
   file. A version-2 B-tree header and a fractal heap header each carry a
   checksum over the fields these guards read, and it is checked first: a
   field that a flipped bit puts past a limit fails the checksum and is
   damage, as libhdf5 has it ("incorrect metadata checksum"). An empty
   B-tree, with no root node, reads no node and is past no node limit. Left as parse errors, because the
   format bounds them: 32 filters in a pipeline (`H5Z_MAX_NFILTERS`), a
   chunk rank of 32 (`H5S_MAX_RANK`), and 64 rows in a fractal heap's
   doubling table, which its offset width bounds. A shared message chain
   past 8 hops stays damage: libhdf5 never writes a committed message that
   names another.

## Consequences

- A file read by range costs no more to refuse than its fields take to read:
  no header, heap object or global-heap object is fetched past 16 MiB, however
  large the host says the file is.

- A listing's cost is bounded by the file's own storage: each shared shape is
  refused after reading the block at most twice, in under 3 ms and 5 MB at
  four times the objects. A shared continuation chunk is read once, since
  #2403 checks a chunk before reading it. The 600-group chain lists in 1.5 ms at 3.8 MB.
- A file libhdf5 reads can be refused: one whose objects share a dense
  attribute or link store, or whose groups share a local heap. It is
  reported as unsupported, not corrupt.
- Opening a NetCDF-4 file costs a few more allocations for the claim sets and
  the memoized chunk ranges (+9 allocations, about 2 KB and 3% instructions on
  the perf corpus's `open` rows).
