# fieldglass-netcdf fuzzing

A [`cargo-fuzz`](https://github.com/rust-fuzz/cargo-fuzz) target for the NetCDF
parse path. `fieldglass-netcdf` parses attacker-controllable bytes; the [classic](https://docs.unidata.ucar.edu/netcdf-c/current/file_format_specifications.html#classic_format_spec)
(CDF-1/2/5) path walks the dim_list / gatt_list / var_list with offset- and
length-driven reads, so this drives `NetcdfReader::from_bytes` against arbitrary
input and asserts it never panics, over-reads, or hangs.

For [NetCDF-4](https://docs.unidata.ucar.edu/netcdf-c/current/file_format_specifications.html#netcdf_4_spec) / [HDF5](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html) input the target also drives `NetcdfReader::hdf5_metadata`,
the on-demand deep walk — [object headers](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsec_fmt3_dataobject_hdr), group and link tables, dense-attribute
[fractal heaps](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsec_fmt3_infra_fractalheap) and [B-tree v2](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsubsec_fmt3_infra_btrees_v2) indexes, and the [filter pipeline](https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t3.html#subsubsec_fmt3_dataobject_hdr_msg_filter) — so the bounded,
fail-safe traversal hardened under #33 is fuzzed alongside the classic header
parser, not just the eager superblock probe. It then decodes the values of the
first few variables, which reads every chunk through the filter pipeline
(deflate, shuffle, fletcher32, zstd and szip) and the chunk indexes that locate
them.

This crate is intentionally **not** a member of the workspace, so the standard
stable-toolchain gates (`cargo fmt/clippy/test --workspace`) never try to build
the nightly-only libFuzzer target.

## Run

```sh
# from crates/fieldglass-netcdf/fuzz
cargo +nightly fuzz run parse
```

The seed corpus under `corpus/parse/` is some of the crate's NetCDF test fixtures,
including the three szip files (#421), plus `oom_large_fill_dataset.h5`. That one
is the 13 KB input on which the time-boxed CI run reported out-of-memory: a
mutated HDF5 file whose second dataset declares a chunked 9,175,044 × 16 shape
of four-byte elements, whose decode would hold about 2.9 GB. The reader now
refuses it before allocating (#847), and the target reads each variable's shape
first and skips decoding one too large for libFuzzer's 2 GB RSS limit that the
reader would still accept (see `MAX_FUZZ_DECODE_ELEMENTS`). That seed's
dataspace states a current extent of 9,175,044 past a maximum of 4, which the
format rules out, so the reader now leaves the dataset out as damaged before
either path (#2399). `large_fill_dataset_valid_extent.h5` is the same file with
that maximum raised to 9,175,044, the 8 bytes at 6216; h5py opens it, and it
keeps both paths in place.
`hdf5_duplicate_chunk_records.h5` (24 KB, from
`tools/build_hdf5_duplicate_chunk_fixture.py`; see `tests/fixtures/NOTICE.md`)
names one 16 MB gzip chunk 16 times through a hand-built chunk B-tree. It took
about 10.6 s on the fuzz build when every record was inflated; the reader now
reads the chunk once (#837). `hdf5_shared_chunk_records.h5` (23 KB, same
builder) names one such chunk at sixteen different origins, which is legal,
and is read once too. `hdf5_shared_chunk_records_masks.h5` (23 KB) is the same
with the records' filter masks differing only above the pipeline's filters,
which the reader also reads once (#888).
`timeout_chunk_btree_self_naming_leaf.h5` (24 KB) is the input on which the
CI run on master timed out: libFuzzer's mutation of
`hdf5_duplicate_chunk_records.h5` whose chunk B-tree leaf says it is level 1
and names itself four times. The walk followed it about a million times, 16 s
on the fuzz build. The reader now refuses a node that is not one level below
its parent, and this input takes about 1 ms (#2126). CI
runs this target time-boxed on pull requests that touch the crate; see
`.github/workflows/fuzz.yml`.
