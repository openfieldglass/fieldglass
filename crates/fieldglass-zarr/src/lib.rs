//! Reads Zarr v2 and v3 stores from the bytes you hand it.
//!
//! A Zarr store keeps each array as a grid of chunks, and each chunk as its
//! own small object, usually compressed. This crate reads a store's layout,
//! reads any region of an array by fetching only the chunks that region
//! covers, and undoes each chunk's compression to get its numbers back. It
//! never opens files or makes network requests itself, so the same code reads
//! a local folder, objects fetched over HTTP, or a cloud bucket.
//!
//! These pages are for writing code against the crate. The
//! [crate's README](https://crates.io/crates/fieldglass-zarr) covers what it
//! reads and has short runnable examples, one per question.
//!
//! # Reading a whole store
//!
//! [`ZarrStore`] walks a store, either edition, consolidated or not, and
//! describes its groups, arrays and shared dimensions in `fieldglass-core`'s
//! array model. It reads through the [`ObjectSource`] trait, so a directory, a
//! bucket and a browser's map of fetched objects are the same store to it. It
//! also implements [`ArraySource`], the same interface the NetCDF readers
//! present, so a program that reads one kind of container reads the others
//! the same way.
//!
//! A store zipped into one file (`.zarr.zip`, as zarr-python's `ZipStore`
//! writes it) is read through `ZipObjects`, an [`ObjectSource`] over the
//! archive's bytes, behind the default `zip` feature. Named rather than
//! linked, because this page is built without that feature too.
//!
//! Values come back as stored, or in physical units through
//! [`ArraySource::read_region_physical`], which applies the array's
//! `scale_factor`, `add_offset` and `_FillValue` from the attributes
//! [`ZarrStore`] reads.
//!
//! # Where a kerchunk reference differs from the file
//!
//! Ten known differences from reading a netCDF or HDF5 file directly. A classic or
//! NetCDF-4 `byte` with no `_Unsigned` attribute, whose valid range is one of
//! unsigned bytes (a low end of 0 or more and a high end from 128 to 255),
//! reads as unsigned when the file is opened with `fieldglass-netcdf`, as the
//! NetCDF Users Guide allows. Through a kerchunk reference to the same file
//! it reads as signed bytes, as any Zarr `|i1` array does: the reference
//! states the bounds as JSON numbers, or from a classic file as text
//! (below), and does not record its source format. The file reads a range
//! stated as text as signed bytes too (#2784).
//! A bound past 127 is then reported under `cf.attribute.value-of-type` and
//! not used, and a `valid_range` with such an end is not used at all. A
//! `_FillValue` or `missing_value` attribute past 127 matches no stored byte
//! and is reported too. A `valid_min` stated on its own beside such a
//! `valid_max` still applies, so a `valid_min` of 0 masks the bytes the file
//! reads as 128 and up.
//!
//! A netCDF variable with no `_FillValue` holds its type's default fill in
//! a cell nobody wrote, such as 9.969209968386869e36 for a `float` or
//! -32767 for a `short`. Opened with `fieldglass-netcdf`, that cell is
//! missing, as netCDF4-python and `ncdump` read it (a `byte`'s default fill
//! is data either way). kerchunk 0.2.10 writes such a variable with a
//! `fill_value` of `null` and no `_FillValue`, from a classic file and a
//! NetCDF-4 one alike, so through its reference the default fill reads as
//! a value, as on any Zarr array, and nothing is reported. An `_Unsigned`
//! short reads it as 32769. kerchunk's own read through zarr-python does
//! not mask it either. So too for a variable whose `_FillValue` is not
//! used, such as a `double` 1e-46 on a `float`, which rounds to zero: the
//! file masks the default fill in its place, and the reference does not.
//! kerchunk 0.2.10 writes a NetCDF-4 variable's `_FillValue` as the array's
//! `fill_value`, cast to its data type, so that 1e-46 reaches the reference
//! as 0, which masks every stored zero, with the `zarr.reference.fill-value`
//! finding below.
//!
//! A classic variable that states both a `_FillValue` and a
//! `missing_value` loses its `_FillValue` through a reference from kerchunk
//! 0.2.10's `NetCDF3ToZarr`, which puts the `missing_value` in the array's
//! `fill_value` and drops both attributes (#2719). Opened with
//! `fieldglass-netcdf`, a cell at either is missing. Through the reference
//! only a cell at the `missing_value` is, and a cell at the `_FillValue`
//! reads as data. Nothing is reported: the reference no longer holds the
//! value, so no reader of it can recover it. kerchunk's own read and
//! xarray 2026.7.0 read the reference the same way.
//!
//! A plain HDF5 dataset, one that is no netCDF variable, reads a stored
//! value equal to its HDF5 fill value as missing through a kerchunk
//! reference, where the file keeps it (#2777). HDF5's fill value is what
//! an element nobody wrote holds, all zero bytes unless the file sets
//! another, and marks no value missing: opened with `fieldglass-netcdf`
//! the value is data, as netCDF4-python 1.7.4 reads it. kerchunk 0.2.10
//! writes the fill as the array's `fill_value` and states no `_FillValue`,
//! so for a dataset h5py wrote with no fill of its own a stored 0 is
//! missing. In a coordinate, placement keeps its zeros (#1305), but the
//! array's own read and its axis values mask them.
//! The reference is read as it states, as xarray 2026.7.0 reads it, and
//! each array, a coordinate included, whose `fill_value` of 0 is read as its
//! `_FillValue` has a `zarr.reference.fill-value` finding when the
//! reference reads any chunk of it out of a byte range of the file, or
//! holds its chunks inline and reads some other key out of a byte range,
//! as kerchunk writes a chunk shorter than its inline threshold (#2785).
//! So does an array the reference holds no chunk of, beside a byte range:
//! kerchunk writes no key for a chunk no one wrote, so a dataset never
//! written, which the file reads as its fill, all zeros, reads as missing
//! through the reference (#2803). Its finding says the reference holds no
//! chunk of it. An array whose stated shape has no cells, such as a
//! dataset of shape `(0,)`, is not listed: the file holds no value of it.
//! Through a reference it can still read longer, all missing, on a
//! dimension another array makes longer (#2751).
//! A reference whose every key is inline is not listed, so neither is an
//! HDF5 file small enough for kerchunk to inline all of it, nor a
//! `MultiZarrToZarr` reference over small HDF5 files whose chunks it
//! inlined, nor one to an HDF5 file none of whose datasets was written,
//! which holds no chunk at all. An array whose file
//! sets another fill, such as h5py's `fillvalue=-1`, has none: kerchunk
//! writes a NetCDF-4 variable's `_FillValue` the same way, so the
//! reference cannot tell the two apart. For the same reason a netCDF
//! variable whose fill is 0 is listed too, though the file masks its
//! zeros as well: a NetCDF-4 one whose `_FillValue` is 0, and a classic
//! one whose `_FillValue` or `missing_value` is 0, which `NetCDF3ToZarr`
//! moves into the `fill_value`. A reference whose chunks are whole
//! objects, as kerchunk's `single_zarr` writes for a Zarr store, or that
//! holds no byte range, as `MultiZarrToZarr` writes over those, is not
//! listed. Nor is an array with a chunk that is a whole object and none a
//! range. A reference to a Zarr store that states each chunk as a byte
//! range, as VirtualiZarr 2.9.0's kerchunk writer does, is listed, though
//! its chunks read as the store's own do.
//!
//! A `double` `_FillValue` or `missing_value` on a `float` that is no
//! `float`, such as 0.1, is no difference: both read it as the nearest
//! `float` (#2620, #2700).
//!
//! A classic variable's `valid_range`, `valid_min` or `valid_max` is no
//! difference, though `NetCDF3ToZarr` writes it as the text numpy prints,
//! such as `"[    0 10000]"` for a `short` range of 0 to 10000 (#2719),
//! but for one case below. A `_FillValue`, `missing_value` or bound stated
//! as text on a numeric array is read as the numbers the text holds, when
//! it holds as many as the attribute takes and nothing else, as a
//! `cf.attribute.value-of-type` repair that names the text. Any other text
//! is not used, and its finding says why. kerchunk's own read applies no
//! valid range, and xarray 2026.7.0 applies none to the file or the
//! reference; netCDF4-python 1.7.4 does not use a bound stated as text.
//!
//! The one case: numpy prints an array to 8 significant digits, where it
//! prints a single number in full. So a `double` `valid_range` of
//! 0.1234567891 to 1 reaches the reference as `"[0.12345679 1.        ]"`,
//! and through the reference a stored 0.1234567895, inside the file's
//! range, is missing. The text holds no more than that, so no reader of it
//! can recover the range the file states. A `valid_min` or `valid_max`
//! keeps every digit.
//!
//! A classic variable with a `scale_factor` or `add_offset` stated as text,
//! such as an `add_offset` of `"10"`, reads as stored when opened with
//! `fieldglass-netcdf`: neither of the pair is applied, and each one stated
//! as text has a `cf.attribute.packing-type` finding. kerchunk 0.2.10's
//! `NetCDF3ToZarr` converts such a text to a number with Python's `float()`,
//! so through its reference the variable is unpacked and nothing is
//! reported. In a coordinate this also moves the field. With a
//! `scale_factor` of 10 and an `add_offset` of `"0"`, stored latitudes of 1,
//! 2 and 3 read as 1, 2 and 3 from the file and as 10, 20 and 30 through the
//! reference.
//!
//! A variable on a fixed dimension whose HDF5 dimension scale is shorter
//! than the variable is not valid netCDF, as a fixed dimension has one
//! length. Opened with `fieldglass-netcdf`, the variable is listed on
//! anonymous axes of its own lengths, with a note (#2412). kerchunk 0.2.10 records
//! no maximum extent, so a reference cannot tell that dimension from an
//! unlimited one, and is read as one would be (#2746): the dimension takes
//! the variable's length, and the scale reads as missing past its own
//! values, with a `zarr.dimension.length` finding. netCDF-C reads such a
//! variable cut to the scale's length.
//!
//! A NetCDF-4 variable written to fewer records than its unlimited
//! dimension is no difference (#2694), a coordinate among them (#2746).
//! kerchunk 0.2.10 gives it the length of its own HDF5 dataset and writes no
//! length for the dimension, so the reference states a shorter axis than
//! another variable's on the same dimension. Here the dimension takes the
//! longest of them, as netCDF-C gives it, and each shorter variable reads
//! its records past its own as missing, as the file does, with a
//! `zarr.dimension.length` finding that the file read does not list.
//! xarray 2026.7.0 refuses such a reference, for conflicting sizes of the
//! dimension, and zarr-python reads the shorter array at its own length.
//!
//! Nor is an HDF5 dataset with no dimension scale, in a file of one group
//! and no dimension scales where no growing axis has a fixed axis's length
//! (#2746). kerchunk 0.2.10
//! names such an axis `phony_dim_N` after its position `N`, so the first
//! axis of every such dataset of a group has one name whatever its length,
//! and keeps nothing else that says the axis has no scale. Over a
//! reference, axis `N` named `phony_dim_N` is read as unnamed, and named by
//! extent as the file read names it in such a file, unless its group
//! proves the name real. netCDF-C, nccopy and xarray name real dimensions
//! so when they convert an HDF5 file with no dimension scales. An array of
//! the group that states the name on another axis than `N`, which kerchunk
//! never writes, proves it at any length. An array named after it, as a
//! dimension scale is, proves it at its own length only, unless its chunk
//! is longer than it, as libhdf5 allows only on an unlimited dimension. So
//! one case is left: a dimension scale named `phony_dim_N` on an unlimited
//! dimension, holding a whole chunk's worth of records or more, that no
//! array states on another axis. An axis of that dimension of another
//! length is then read as a placeholder of its own.
//!
//! In any other file such an axis is named differently (#2752). Opened
//! with `fieldglass-netcdf`, it is named as netCDF-C names it: numbered
//! across the whole file, each group's child groups before its own
//! datasets, from past every dimension id, and put on a dimension of its
//! group that has its length and agrees about growing, a dimension scale
//! included, so a growing and a fixed axis of one length are two
//! dimensions. Over a reference, each
//! group's anonymous axes are numbered on their own, from the lowest number
//! the group's named dimensions leave free, by length alone, and none is
//! put on a named dimension: the reference keeps no dimension ids and no
//! maximum extents, and does not say which arrays had no scale. The one
//! exception is a later axis of a dimension scale, below.
//!
//! A coordinate variable of more than one dimension, such as `lat(lat,
//! lon)` or `station(station, nv)`, is a dimension scale of that rank in a
//! NetCDF-4 file, which names its axes in the hidden `_Netcdf4Coordinates`
//! (#2802). libhdf5 attaches no scale to a scale, and kerchunk 0.2.10 names
//! every axis of one after the scale's own path, so the reference states
//! `lat` on `["lat", "lat"]`, and `g/lat` in a group on `["g/lat",
//! "g/lat"]`, and drops `_Netcdf4Coordinates`. Over a reference, an array
//! whose every axis states its own path is read as such a scale: its first
//! axis keeps the name, and each later axis is put on the one dimension of
//! its group that has its length and that the array's other axes are not
//! on, an enclosing group's included when an array of the group is on it,
//! as netCDF-C puts an axis with no scale. With no such dimension, or more
//! than one, an axis of the first axis's length keeps the array's name, as
//! stated, and one of another length is named by extent. An array that
//! names another dimension twice, or a bare name in a group, is read as
//! stated. An axis put on a dimension by its length, one that keeps the
//! array's name out of more than one dimension of its length, and one left
//! unnamed has a `zarr.reference.scale-axis` finding that names the axis
//! and the dimension it is read on, correct reads included, as the
//! reference cannot show the choice is right. It can be wrong in these
//! cases:
//!
//! * A dimension that nothing but the scale is on, such as an `nv` that no
//!   other variable uses. kerchunk writes no array for it, so the axis is
//!   put on any other dimension of the group of the same length, such as a
//!   `bnds` of 2, or `level` under `lat(lat, lon)`, and a field on that
//!   grid can be placed through the wrong one. With none, the axis is named
//!   by extent, or keeps the scale's name at the scale's first length.
//! * A coordinate that really names its own dimension twice, such as a
//!   square `t(t, t)`, beside another dimension of that length: read on
//!   `(t, x)`. A reference cannot tell it from `lat(lat, lon)`, which is far
//!   more common, whether kerchunk wrote it from a NetCDF-4 file, from a
//!   classic file with `NetCDF3ToZarr`, which never names an axis after its
//!   array for want of one, or from a Zarr store.
//! * Two dimensions of the group of the axis's length: the reference does
//!   not say which the file names, and the axis keeps the scale's name or
//!   is named by extent.
//! * A scale on an unlimited dimension that holds fewer records than it,
//!   such as `lat(lat, time)` written for 2 of 5 records: no dimension has
//!   its length, and the axis is named by extent, `phony_dim_0`.
//! * A plain HDF5 file's scale of more than one axis, with no
//!   `_Netcdf4Coordinates`, which netCDF-C refuses to open, names nothing
//!   for its later axes: `fieldglass-netcdf` reads them as anonymous, and
//!   the reference puts them on a dimension of their length as above.
//!
//! A variable of a group can also be on a dimension of a group enclosing
//! it (#2751). kerchunk 0.2.10 names an axis with a dimension scale after the
//! scale's HDF5 path less its leading `/`: `t` for the root's, and `g/y`
//! for the group `g`'s, from `g` and from every group inside it. Over a
//! reference, a name with a `/` is read as that path, and a name alone as
//! the dimension of the nearest group that declares it, the array's own
//! first, as netCDF-C finds a dimension in a group and then in its
//! parents. A group shares that dimension only when the two give the name
//! one length, each that of its longest axis on it, as xarray's DataTree
//! requires a group to agree with its parent, or when an axis on the name
//! alone in any group can grow, its chunk longer than it, as netCDF-C
//! chunks a variable on an unlimited dimension, which is one dimension for
//! every group (#2776). A shared dimension is as long as the longest axis
//! on it, whichever group each array is in. Otherwise the group keeps a
//! dimension of its own, as a store of its own does, and the arrays of the
//! group above are not read longer. So a reference to a Zarr store reads
//! as the store does in a directory except in two cases, where it shares
//! the name at another length: an array on it whose chunk is longer than
//! the array, and an array on it with no values on that axis, whose chunk
//! is always longer. Each array shorter than the shared dimension is then
//! read at the dimension's length, with a `zarr.dimension.length` finding.
//! Four cases are left, where the reference does not say which dimension
//! is meant, or the tree cannot name it:
//!
//! * A dimension of the root with no coordinate that no variable of the
//!   root is on. netCDF-C stores it as a dimension scale holding no data,
//!   which kerchunk leaves out, so the name a variable of `g` states for it
//!   is read as `g`'s: `g/time`, where the file has `time`.
//! * A variable of `g` on the root's `t` while `g` has a `t` of its own.
//!   kerchunk writes `t` for the root's and `g/t` for `g`'s, but the tree
//!   finds a name in the nearest group that has it, so `t` is read as
//!   `g`'s. Two axes of one variable named so are then one dimension, a
//!   clash if their lengths differ. netCDF4-python cannot create such a
//!   file, as it names a variable's dimensions and finds each by name from
//!   the variable's group.
//! * A path to a dimension past a nearer group that declares the same name,
//!   such as `g/t` from `g/h` while `g/h` has a `t`. The tree finds a name
//!   in the nearest group that has it, so it could not name `g`'s, and the
//!   path is read as a name of the array's own group, as before #2751.
//! * A variable of `g` on the root's unlimited `t` with another number of
//!   records than the root's variables, when no variable on `t` in any
//!   group has a chunk longer than it: every one holds at least a chunk's
//!   worth of records, as one chunked by one record does. The reference
//!   then reads as a Zarr store whose group gives a name another length:
//!   `g` has a `t` of its own.
//!
//! A NetCDF-4 variable named like a dimension of its group that is not
//! its coordinate variable, such as `x(t, x)`, is no difference (#2768).
//! netCDF-C stores it as `_nc4_non_coord_x`, as the dimension's scale has
//! the name, and lists it as `x`; kerchunk 0.2.10 keeps the stored name.
//! Over a reference such an array is listed without the prefix, as
//! [`without_non_coord_prefix`](fieldglass_core::array::without_non_coord_prefix)
//! takes it off, unless the store has another array, or a node that may be
//! one, at the shorter name. Its chunks are read from under the stored
//! name.
//!
//! Only a store opened over a kerchunk reference is read so: a store of
//! its own whose arrays give a dimension two lengths keeps the first, with
//! the others on anonymous axes (#2459), its `phony_dim_N` names are
//! names, and each group's arrays name its own dimensions, whatever a group
//! enclosing it declares.
//!
//! # Where a read differs from xarray
//!
//! A Zarr v2 `bool` array's `fill_value` is not read as its `_FillValue`
//! (#2699). xarray 2026.12.0 reads it as one, so on an array whose fill is
//! `false`, which zarr-python 2.18.7 writes for a `bool` array by default,
//! it masks every stored `false`, and on one whose fill is `true` every
//! stored `true`. A flag such as a land/sea mask then shows half of its
//! cells as missing. Here a read, raw or physical, keeps every stored
//! `false` and `true` as 0 and 1. The v2 spec gives `fill_value` as the
//! default value for "uninitialized portions of the array", and zarr-python
//! reads a chunk the store never wrote as the fill; here, by the owner's
//! decision on #2699, such a chunk reads as missing. The fill is still what
//! [`ArrayMetadata::fill_value`] gives. The case is
//! `tests/fixtures/zips/bool_fill_v2.zarr.zip`. A numeric v2 array's fill
//! is its `_FillValue` when its attributes state none, as xarray reads it,
//! and a v3 array's is never one.
//!
//! A Zarr v2 array that states a `_FillValue` attribute other than its
//! `fill_value` has the attribute's value masked in a physical read, and a
//! chunk the store never wrote holds the `fill_value` (#2692). The v2 spec
//! gives `fill_value` as the value for "uninitialized portions of the
//! array", and the CF conventions give `_FillValue` as the value that
//! marks a stored one missing, so each is read as its spec says, which is
//! how netCDF-C 4.9.3 reads such a store. xarray 2026.7.0 takes a v2
//! `fill_value` as the `_FillValue` whatever the attribute says, so it
//! masks the `fill_value` and reads the attribute's value as data. netCDF-C
//! writes the two with one value, and xarray writes a v2 array's
//! `_FillValue` as its `fill_value` alone, so a store whose two differ was
//! written another way, and a reader cannot tell which was meant: the
//! store lists a `zarr.attributes.fill-value` finding that names the array
//! and both values. A `bool` array's `_FillValue` of 0 or 1 is masked too,
//! though its `fill_value` is not. The case is
//! `tests/fixtures/zips/fill_value_attribute_v2.zarr.zip`.
//!
//! An `_Unsigned = "true"` `int16` or `int32` array whose `_FillValue` is
//! stated as the unsigned value of a stored one, 65535 or 4294967295, has
//! that stored value, -1, masked, and the repair is a
//! `netcdf.attribute.unsigned-sentinel` finding (#2718), as a NetCDF reader
//! reads it. xarray 2026.7.0 refuses such an array with `OverflowError`
//! ("Python integer 65535 out of bounds for int16"). The NUG says "The
//! `_FillValue` attribute should have the same data type as the variable it
//! describes", so the entry is mis-stated, and is read as the bits it
//! names. A `missing_value` so stated is masked by both. The cases are in
//! `tests/unsigned_sentinel.rs`, and the oracle in `tests/fixtures/NOTICE.md`.
//!
//! An `int64` or `uint64` array's `_FillValue`, `missing_value` and
//! presented `fill_value` mask only the stored integer they state (#2772),
//! as netCDF-C compares them. xarray 2026.7.0 widens both to `float64`
//! first, where `i64::MAX` and `i64::MAX - 1` are one number, 2^63, so a
//! `missing_value` of `i64::MAX` masks its neighbor too, and a
//! `missing_value` of 2^63, which is no `int64`, masks both. Here that one
//! masks nothing, and is a `cf.attribute.value-of-type` finding. The cases
//! are `tests/fixtures/zips/wide_sentinel_v2.zarr.zip` and
//! `wide_sentinel_v3.zarr.zip`. A `valid_range`, `valid_min` or
//! `valid_max` on such an array is still compared in `f64`.
//!
//! # Decoding one chunk you already hold
//!
//! For the low-level path, `ChunkDecoder` reads an array's metadata document
//! and decodes the bytes of one chunk:
//!
//! ```
//! use fieldglass_zarr::ChunkDecoder;
//!
//! // A `.zarray`, as zarr-python writes one. `compressor: null` means the
//! // chunk is the raw little-endian elements.
//! let zarray = r#"{
//!     "zarr_format": 2, "shape": [4, 6], "chunks": [2, 3],
//!     "dtype": "<f4", "order": "C", "fill_value": 0.0,
//!     "compressor": null, "filters": null
//! }"#;
//! let decoder = ChunkDecoder::from_v2_metadata(zarray)?;
//!
//! let chunk: Vec<u8> = (0..6u32).flat_map(|i| (i as f32).to_le_bytes()).collect();
//! assert_eq!(decoder.decode_raw_values(&chunk)?, vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
//! # Ok::<(), fieldglass_zarr::FieldglassError>(())
//! ```
//!
//! # What it doesn't do
//!
//! It doesn't fetch anything. The objects arrive in an [`ObjectSource`] the
//! host filled, the same way every other Fieldglass reader is handed its bytes
//! (ADR-0005). Working out which byte ranges of another object a chunk sits
//! in, for example an entry in a kerchunk reference document, is
//! `fieldglass-fetchplan`'s job.
//!
//! It doesn't write. The compressors only exist in the forward direction under
//! `#[cfg(test)]`, where a round trip checks each one.
//!
//! It doesn't read text, dates, structured records, complex numbers or 16-bit
//! decimals, and it doesn't decode a codec outside the table below. These are
//! refused by name instead of being misread.
//!
//! # Codecs
//!
//! | Codec | v2 `id` | v3 `name` | Notes |
//! |---|---|---|---|
//! | blosc | `blosc` | `blosc` | Container plus one of blosclz, lz4, lz4hc, zlib, zstd; byte or bit shuffle. Snappy is refused. |
//! | zlib | `zlib` | | RFC 1950. |
//! | gzip | `gzip` | `gzip` | RFC 1952, header fields and all. |
//! | zstd | `zstd` | `zstd` | Bounded window and output. |
//! | LZ4 | `lz4` | | The numcodecs framing: a four-byte length, then a block. |
//! | shuffle | `shuffle` | | Byte transpose; v3 reaches it through blosc. |
//! | fixedscaleoffset | `fixedscaleoffset` | | numcodecs' filter: stored codes, decoded as `code / scale + offset` in numpy's arithmetic. A filter only. |
//! | bytes | | `bytes` | States the element byte order. |
//! | transpose | | `transpose` | Axis permutation; v2's `order: "F"` is the same thing. |
//! | crc32c | | `crc32c` | Castagnoli, appended little-endian. |
//! | sharding | | `sharding_indexed` | See `Shard`. |
//! | kerchunk GRIB | `grib` | `grib` | A chunk that is one GRIB message, decoded by a `GribDecode` the caller hands in. Alone in its chain. |
//!
//! The codecs sit behind the default `codecs` feature, so a program that only
//! needs to read an array's metadata can leave the decompressors out.
//!
//! # How much one read holds
//!
//! Two limits, each on a different thing (#2813):
//!
//! * The region a read returns holds at most [`MAX_FIELD_POINTS`] values,
//!   64 Mi, one field. A larger region is refused before anything is
//!   fetched.
//! * A chunk is fetched and decoded whole, whatever part of it the region
//!   wants, and may decode to at most 256 MiB
//!   ([`MAX_CHUNK_BYTES`](fieldglass_core::array::MAX_CHUNK_BYTES)),
//!   compressed or not. A larger one is refused before it is fetched or
//!   decompressed (#2829). So is each inner chunk of a shard, and a shard
//!   with codecs over it, which is fetched whole. A shard with none is read
//!   by its index, and is not held to it. A kerchunk reference to an HDF5
//!   contiguous dataset or a NetCDF-3 variable is one chunk with no codec,
//!   so one past 256 MiB is refused here though its file reads a region of
//!   it, until a later release reads a region of such a chunk by range
//!   (#2837).
//!
//! A chunk is not held to the field cap. Only the part of it inside the
//! region is read out as values, so a read holds the chunk's decoded bytes
//! and the region, and a chunk of more than 64 Mi elements reads a region of
//! it when it decodes to no more than 256 MiB: a `uint8` chunk of 80 Mi
//! elements, or an `int16` one. A shard is read an inner chunk at a time,
//! only the inner chunks the region touches, whether it is given whole or by
//! range. A chunk of kerchunk's `grib` codec is one GRIB message, decoded
//! whole to values, and is held to the field cap as well.
//!
//! Some public stores have chunks past 256 MiB, and are refused in this
//! release. The NOAA National Water Model retrospective forcing stores chunk
//! their `float32` variables as `[672, 350, 350]`, 314 MiB decoded, so no
//! region of them reads.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![forbid(unsafe_code)]

#[cfg(feature = "codecs")]
use fieldglass_core::error::{counted, shape_words};
// Two modules other workspace crates reach, so `pub`, but hidden from the
// docs and not part of this crate's API: a release may change or remove them
// (#2085). `fieldglass-fetchplan`'s kerchunk reader decodes inline `base64:`
// chunks with `base64` rather than carrying a second decoder (see the module's
// own documentation); fetchplan is published, so `pub(crate)` would cut it
// off. `blosc::decompress` is the codec on its own, which `fieldglass-perf`'s
// codec-ceiling row measures with nothing of the chain around it; routing that
// row through `ChunkDecoder` would copy the stored bytes and move its exact
// peak-heap figure. Every other module is an implementation detail behind the
// names re-exported below (#1076).
#[doc(hidden)]
pub mod base64;
#[cfg(feature = "codecs")]
#[doc(hidden)]
pub mod blosc;

// The decode half. Behind `codecs` (on by default) so a consumer that only
// reads an array's metadata links no decompressor — see the feature's own
// comment in Cargo.toml. `dtype` and `metadata` stay ungated: reading a
// document is not decoding one.
#[cfg(feature = "codecs")]
mod blosclz;
#[cfg(feature = "codecs")]
mod codec;
#[cfg(feature = "zip")]
mod crc32;
#[cfg(feature = "codecs")]
mod crc32c;
// `zip` inflates a deflated entry with it, and nothing else of the module.
#[cfg(any(feature = "codecs", feature = "zip"))]
#[cfg_attr(not(feature = "codecs"), allow(dead_code))]
mod deflate;
mod dtype;
#[cfg(feature = "codecs")]
mod fixedscaleoffset;
// kerchunk's `grib` codec (#2065). Parsed here, decoded by the caller's
// `GribDecode`: no GRIB reader is linked, so it adds no dependency.
#[cfg(feature = "codecs")]
mod grib;
mod json;
#[cfg(feature = "codecs")]
mod lz4;
mod metadata;
mod rules;
#[cfg(feature = "codecs")]
mod shard;
#[cfg(feature = "codecs")]
mod shuffle;
#[cfg(feature = "zip")]
mod zip;
// The store walker. Not behind `codecs`: listing what a store holds reads
// documents only, and a region read without the feature says so rather than
// failing to compile.
mod store;
#[cfg(feature = "codecs")]
mod zstd;

#[cfg(feature = "codecs")]
pub use codec::{Codec, CodecChain};
pub use dtype::{DType, Endian, ScalarKind};
#[cfg(feature = "codecs")]
pub use fixedscaleoffset::FixedScaleOffset;
#[cfg(feature = "codecs")]
pub use grib::{GribCodec, GribDecode, GribDecoded, GribOutput, GribRequest};
pub use json::{non_finite_count, read_json, standard_json};
pub use metadata::{ArrayMetadata, CodecSource, ElementOrder};
pub use rules::RULES;
// Re-exported for the reason `FieldglassError` is: a consumer reading an
// array's metadata gets the shared model's types without a `fieldglass-core`
// line of its own, and so cannot take one without `default-features = false`.
/// The shared allocation cap this crate's own cap is built from (#707), so a
/// consumer of this crate alone can name the bar every reader is held to
/// without a `fieldglass-core` line of its own.
pub use fieldglass_core::MAX_FIELD_POINTS;
/// What `ArraySource::unread_attribute_names` returns, as `ZarrStore` now
/// answers it (#1970), so a consumer of this crate alone can read it.
pub use fieldglass_core::UnreadAttributeNames;
pub use fieldglass_core::array::{ArrayError, ChunkGrid, ChunkKeyEncoding};
/// The shape a container states an array it left out in (#709), and the code
/// it gives for why (#1129), so a consumer of this crate alone can read
/// `ArraySource::left_out` without a `fieldglass-core` line of its own.
pub use fieldglass_core::{LeftOut, LeftOutCause};
// What `ZarrStore` is read through and what it reads into, so a consumer holding
// a store can name the trait, the tree and the seam without a `fieldglass-core`
// line of its own (#658).
pub use fieldglass_core::array::{ArrayDescription, ArraySource, Group};
/// What [`ZipObjects`] reads an archive through, so a consumer of this crate
/// alone can name it.
#[cfg(feature = "zip")]
pub use fieldglass_core::bytes::ByteSource;
pub use fieldglass_core::bytes::{ByteRange, ObjectSource, RangeOrigin};
pub use store::{
    ConsolidatedDocuments, HeldIn, MAX_REGION_ELEMENTS, Passed, ZarrStore, below_leaves,
    consolidated_documents, ignored_prefixes, listed_below_arrays, node_findings,
    node_findings_past, read_document, walk_stops_at,
};
#[cfg(feature = "codecs")]
pub use store::{InnerChunkRange, ShardIndexRange};
#[cfg(feature = "zip")]
pub use zip::ZipObjects;
// Re-exported so a consumer needs no direct `fieldglass-core` line in its
// manifest, and so cannot take one without `default-features = false` — which
// would re-enable `render` and `fs` across the whole dependency graph (#537).
pub use fieldglass_core::{
    FieldglassError, FieldglassErrorLocation, Finding, ReaderAction, Reference, Rule, Severity,
};
#[cfg(feature = "codecs")]
pub use shard::{
    IndexLocation, MAX_SHARD_ENTRIES, Shard, ShardIndex, ShardLayout, Sharding, StoredShape,
};

/// The decode side of one Zarr array: its element type, its chunk shape, and
/// the codec chain its chunks were written through.
///
/// Built from an array's metadata document — a v2 `.zarray` or a v3
/// `zarr.json` — and then applied to as many chunks as the caller has. Nothing
/// about it is per-chunk, so a host builds one per array and reuses it.
#[cfg(feature = "codecs")]
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkDecoder {
    dtype: DType,
    chunk_shape: Vec<usize>,
    chain: CodecChain,
    fill_value: Option<f64>,
}

#[cfg(feature = "codecs")]
impl ChunkDecoder {
    /// Build the decode side from an already-read metadata document.
    ///
    /// The reading is [`ArrayMetadata`]'s, in either edition, so nothing about
    /// which fields a document has or what they are called is decided twice.
    /// What happens here is what only the decode side needs: turning the codec
    /// configuration into a chain, and settling the byte order.
    pub fn from_metadata(meta: &ArrayMetadata) -> Result<Self, FieldglassError> {
        // The grid is `u64` because an array's declared shape is a file's
        // number and a browser's pointer is 32 bits wide (#561); a chunk shape
        // that does not fit one is a chunk nothing could hold in memory anyway,
        // so it is refused here rather than narrowed silently.
        let chunk_shape = meta
            .grid()
            .chunk_shape()
            .iter()
            .map(|extent| {
                usize::try_from(*extent).map_err(|_| {
                    FieldglassError::Parse(format!(
                        "a chunk extent of {extent} does not fit this target's pointer width"
                    ))
                })
            })
            .collect::<Result<Vec<usize>, _>>()?;

        let dtype = meta.dtype();
        let chain = match meta.codecs() {
            CodecSource::V2 {
                order,
                compressor,
                filters,
            } => {
                let chain = CodecChain::from_v2(compressor.as_ref(), filters.as_ref(), dtype)?;
                // Fortran order is the innermost stage: the elements were laid
                // out that way before any filter saw them. It is the same
                // operation as a v3 `transpose` with the axes reversed, and is
                // carried as one.
                if *order == ElementOrder::Fortran {
                    chain.prepended(Codec::Transpose {
                        order: (0..chunk_shape.len()).rev().collect(),
                    })
                } else {
                    chain
                }
            }
            CodecSource::V3 { codecs } => CodecChain::from_v3(codecs, dtype)?,
        };

        // Refused here rather than at the first shard. The codecs after the
        // (first) sharding codec must run over bytes (#1303), which also
        // names a second sharding codec for what it is. And an array whose
        // shards cannot be put back in its own axis order must not read as
        // one that can (#1343). A plain sharded chain allocates nothing for
        // either.
        if let Some(at) = chain
            .steps()
            .iter()
            .position(|step| matches!(step, Codec::Sharding(_)))
        {
            crate::codec::check_after_sharding(&chain.steps()[at + 1..])?;
        }
        chain.shard_order(chunk_shape.len())?;

        // kerchunk's `grib` codec turns a whole GRIB message into numbers, so
        // nothing can stand before it, and kerchunk writes nothing after it.
        // A chain that pairs it with anything is refused, naming what else is
        // there, rather than decoded with half of it ignored. An array in
        // Fortran order counts: its transpose is a step before the codec.
        if chain
            .steps()
            .iter()
            .any(|step| matches!(step, Codec::Grib(_)))
        {
            let Some(grib) = chain.grib() else {
                let gribs = chain
                    .steps()
                    .iter()
                    .filter(|step| matches!(step, Codec::Grib(_)))
                    .count();
                // A chain of two `grib` codecs has nothing else to name, so
                // the second one is what the refusal names.
                let others: Vec<&str> = (gribs > 1)
                    .then_some("a second `grib`")
                    .into_iter()
                    .chain(
                        chain
                            .steps()
                            .iter()
                            .filter(|step| !matches!(step, Codec::Grib(_)))
                            .map(Codec::name),
                    )
                    .collect();
                return Err(FieldglassError::UnsupportedSection(format!(
                    "kerchunk's `grib` codec is decoded only as the one codec of its \
                     array, and this array also states {} (a v2 `order` of `F` counts as \
                     a `transpose`)",
                    others.join(", ")
                )));
            };
            grib.check_array(dtype)?;
            crate::grib::grib_plane(&chunk_shape)?;
        }

        // A multi-byte element type has no order until the `bytes` codec gives
        // it one, and a chain without that codec cannot say which order its
        // bytes are in. Defaulting to little would be right nearly always,
        // which is what makes it a bad default. v2 states the order in the
        // dtype itself, so this only ever bites v3.
        let dtype = match (meta.zarr_format(), dtype.size > 1, chain.declared_endian()) {
            (3, true, None) => {
                return Err(FieldglassError::Parse(
                    "a Zarr v3 array of a multi-byte type states no `bytes` codec, so \
                     nothing states the byte order its elements were written in"
                        .to_string(),
                ));
            }
            (_, _, Some(endian)) => dtype.with_endian(endian),
            _ => dtype,
        };

        Ok(Self {
            dtype,
            chunk_shape,
            chain,
            fill_value: meta.fill_value(),
        })
    }

    /// Read a Zarr v2 `.zarray` document.
    ///
    /// `order: "F"` is honored by decoding into C order, so a caller indexes
    /// every array the same way whichever order it was written in. A document
    /// that states no `zarr_format` is read as 2, as
    /// [`ArrayMetadata::from_v2`] reads it, without a word.
    pub fn from_v2_metadata(json: &str) -> Result<Self, FieldglassError> {
        Self::from_metadata(&ArrayMetadata::from_v2(json)?)
    }

    /// Read a Zarr v3 `zarr.json` document for an array.
    ///
    /// A document that states no `zarr_format` is read as 3, as
    /// [`ArrayMetadata::from_v3`] reads it, without a word.
    pub fn from_v3_metadata(json: &str) -> Result<Self, FieldglassError> {
        Self::from_metadata(&ArrayMetadata::from_v3(json)?)
    }

    /// The array's element type, with the byte order its chunks were written
    /// in.
    #[must_use]
    pub fn dtype(&self) -> DType {
        self.dtype
    }

    /// The chunk shape, in elements, last axis fastest.
    #[must_use]
    pub fn chunk_shape(&self) -> &[usize] {
        &self.chunk_shape
    }

    /// The codec chain: every [`Codec`] stage, in the order the encoder
    /// applied them.
    ///
    /// [`CodecChain::steps`] is the whole chain. A Zarr v2 `fixedscaleoffset`
    /// filter is listed there as [`Codec::FixedScaleOffset`], with the
    /// transpose of an array in Fortran order ahead of it.
    #[must_use]
    pub fn chain(&self) -> &CodecChain {
        &self.chain
    }

    /// The array's fill value, when it states one that is a value of its
    /// element type.
    ///
    /// The string spellings both editions use for what JSON cannot hold —
    /// `"NaN"`, `"Infinity"`, `"-Infinity"`, and v3's hex bit patterns — are
    /// read as the numbers they name. A `float32` fill is the nearest
    /// `float32` to the number stated, as [`ArrayMetadata::fill_value`]
    /// reads it (#2620), and a `bool` fill is 0 or 1, which on a v2 array
    /// masks no stored value: a store reads a chunk it never wrote as
    /// missing in its place (#2699). `None` covers "no
    /// fill value", one no number expresses, such as a structured dtype's
    /// base64 blob, which is not invented here, and one that is no value of
    /// the element type, such as 40000 on an `int16`, which a chunk the
    /// store never wrote reads as missing in place of (#2619).
    #[must_use]
    pub fn fill_value(&self) -> Option<f64> {
        self.fill_value
    }

    /// How many bytes one whole chunk decodes to.
    fn chunk_bytes(&self) -> Result<usize, FieldglassError> {
        self.chunk_shape
            .iter()
            .try_fold(self.dtype.size, |acc, &n| acc.checked_mul(n))
            .ok_or_else(|| self.chain.overflow(&self.chunk_shape, self.dtype.size))
    }

    /// Decode one stored chunk to its raw element bytes, in C order.
    ///
    /// The bytes are in the array's stored byte order; [`Self::dtype`] says
    /// which. Use [`Self::decode_raw_values`] to get numbers.
    ///
    /// A compressed chunk that decodes to more than 256 MiB
    /// ([`MAX_CHUNK_BYTES`](fieldglass_core::array::MAX_CHUNK_BYTES)) is
    /// refused before it is decompressed, as
    /// [`ArrayError::ChunkTooLarge`],
    /// the refusal the HDF5 reader gives it (#2804).
    ///
    /// # Errors
    ///
    /// Among others: [`FieldglassError::WrongLayout`] for an array whose
    /// chunks are shards,
    /// which [`Self::decode_shard`] reads.
    /// [`ArrayError::ChunkTooLarge`] for a chain with a decompressor (`blosc`,
    /// `zlib`, `gzip`, `zstd`, `lz4`) whose chunk decodes to more than
    /// 256 MiB, or whose codes behind a `fixedscaleoffset` filter do, before
    /// anything is decompressed. [`FieldglassError::Parse`] for stored bytes
    /// the chain does not decode, or decodes to another length than the
    /// chunk's.
    pub fn decode(&self, stored: &[u8]) -> Result<Vec<u8>, FieldglassError> {
        self.chain.decode(
            stored,
            self.chunk_bytes()?,
            &self.chunk_shape,
            self.dtype.size,
        )
    }

    /// Decode one stored chunk to numbers, in C order.
    ///
    /// **These are the raw stored values.** The codec chain is reversed and the
    /// elements are read out at their declared type; nothing else is applied.
    /// In particular an array written by xarray carries CF `scale_factor` /
    /// `add_offset` / `_FillValue` in its `.zattrs`, and a packed `int16` array
    /// comes back here as integer codes rather than physical units — the same
    /// split `fieldglass-netcdf` draws between
    /// `decode_variable_raw` and `decode_variable_physical`, and for the same
    /// reason: CF is a convention over the container, not part of it.
    ///
    /// This crate has no physical-units counterpart yet because it cannot read
    /// `.zattrs` — it is handed one chunk's bytes and never the store (#658 is
    /// the walker that will have them). The name says raw now so that the two
    /// crates cannot land on opposite defaults once it does.
    pub fn decode_raw_values(&self, stored: &[u8]) -> Result<Vec<f64>, FieldglassError> {
        self.dtype.read_values(&self.decode(stored)?)
    }

    /// Decode one stored chunk of kerchunk's `grib` codec (#2065) to numbers,
    /// in C order: the array's values, or the grid's coordinates, as the
    /// codec's `var` asks.
    ///
    /// `grib` decodes the message, which this crate cannot. Each number is
    /// cast to the codec's `dtype`, as kerchunk casts it, so a `float32`
    /// array reads the `float32` values kerchunk's own read gives. `None` is
    /// a point the message says is missing (kerchunk writes NaN there) or a
    /// coordinate the grid cannot place.
    ///
    /// # Errors
    ///
    /// An array whose chain is not the `grib` codec alone, a decode `grib`
    /// refuses, and a decode whose grid is not the chunk's: another
    /// `(rows, columns)`, or a count of numbers other than their product.
    /// `grib` is asked for the chunk's grid ([`GribRequest::shape`]), and
    /// should refuse a message that states another before decoding it.
    ///
    /// An error `grib` gives has no message, section, template or byte in
    /// its location, since those count within the chunk, not the store: its
    /// words say them, as a place in the chunk's GRIB message (#2375).
    pub fn decode_grib(
        &self,
        stored: &[u8],
        grib: &dyn GribDecode,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        self.decode_grib_in(stored, grib, None, || None)
    }

    /// [`decode_grib`](Self::decode_grib) of the chunk under `key`, which the
    /// store's source reads from `origin` when it says. Asked only of a
    /// refusal, so a read that succeeds looks nothing up.
    pub(crate) fn decode_grib_in(
        &self,
        stored: &[u8],
        grib: &dyn GribDecode,
        key: Option<&str>,
        origin: impl FnOnce() -> Option<RangeOrigin>,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let codec = self.chain.grib().ok_or_else(|| {
            FieldglassError::WrongLayout(
                "this array's chunks are not GRIB messages; decode them with `decode`".to_string(),
            )
        })?;
        let (rows, columns) = crate::grib::grib_plane(&self.chunk_shape)?;
        let decoded = match grib.decode(GribRequest::new(stored, codec, rows, columns)) {
            Ok(decoded) => decoded,
            Err(e) => return Err(crate::grib::in_chunk(e, key, origin())),
        };
        // The decoder's own reading of the grid, checked rather than trusted:
        // a grid of the same count but another shape would land every point
        // in the wrong place. Each refusal names the chunk and where it was
        // read from, as a refusal of the decoder's own does (#2398).
        if decoded.shape() != (rows, columns) {
            let (r, c) = decoded.shape();
            let said = FieldglassError::Parse(format!(
                "the GRIB message is a grid of {} by {}, and the chunk's shape \
                 {} is {rows} by {columns}",
                counted(r, "row"),
                counted(c, "column"),
                shape_words(&self.chunk_shape)
            ));
            return Err(crate::grib::in_chunk(said, key, origin()));
        }
        let values = decoded.into_values();
        if Some(values.len()) != rows.checked_mul(columns) {
            let said = FieldglassError::Parse(format!(
                "the GRIB decoder gave {} for a grid of {} by {}",
                counted(values.len(), "number"),
                counted(rows, "row"),
                counted(columns, "column")
            ));
            return Err(crate::grib::in_chunk(said, key, origin()));
        }
        Ok(if codec.dtype().size == 4 {
            // Deliberately lossy: the codec states `float32`.
            values
                .into_iter()
                .map(|v| v.map(|v| f64::from(v as f32)))
                .collect()
        } else {
            values
        })
    }

    /// Whether this array's chunks are shards holding a grid of inner chunks.
    ///
    /// Also when bytes→bytes codecs, such as a `gzip`, follow the sharding
    /// codec and run over each whole shard (#1303). [`Self::decode_shard`]
    /// reads those too, but their index cannot be fetched by range, so
    /// [`CodecChain::sharding`] is `None` for them.
    #[must_use]
    pub fn is_sharded(&self) -> bool {
        self.chain.split_at_sharding().is_some()
    }

    /// Refuse, before a chunk is fetched, what [`Self::decode`] or
    /// [`Self::decode_shard`] would refuse as past the ceiling (#2804): a
    /// compressed chunk that decodes past it, a shard compressed whole past
    /// it, or a compressed inner chunk of a shard past it. A store calls this
    /// before it names a chunk for a host to fetch. A `grib` chunk is held to
    /// the field cap instead, which [`Self::decode_grib`] checks.
    pub(crate) fn check_ceiling(&self) -> Result<(), FieldglassError> {
        if self.chain.grib().is_some() {
            return Ok(());
        }
        let Some((_, sharding, after)) = self.chain.split_at_sharding() else {
            return self
                .chain
                .check_ceiling(self.chunk_bytes()?, self.dtype.size);
        };
        // In the order `decode_shard` meets them: the codecs over the shard,
        // then each inner chunk.
        if !after.is_empty() {
            let order = self.chain.shard_order(self.chunk_shape.len())?;
            let outer = StoredShape::permuted(
                std::borrow::Cow::Borrowed(&self.chunk_shape),
                order.as_deref(),
            );
            // The shard's own length first, so one past an address is too
            // large, as `chunk_bytes` says, before its bound overflows.
            let shard_bytes = self.chunk_bytes()?;
            let bound = sharding.encoded_bound(&outer, self.dtype.size)?;
            crate::codec::check_unwrap(after, shard_bytes, bound)?;
        }
        sharding.check_ceiling(self.dtype.size)
    }

    /// Decode one stored shard into its inner chunks.
    ///
    /// Only for an array whose chain holds `sharding_indexed`
    /// ([`Self::is_sharded`]); anything else is a chunk and goes through
    /// [`Self::decode`]. Each returned chunk is
    /// raw element bytes in C order, or `None` where the shard holds nothing
    /// and [`Self::fill_value`] stands in.
    ///
    /// The bytes→bytes codecs after the sharding codec, such as a `gzip` over
    /// the whole shard, are undone first (#1303). Each is held to what the
    /// sharding codec can have written: every inner chunk grown by its own
    /// codecs at their worst, and the index. A shard decompressed whole so is
    /// held to the 256 MiB a chunk may decode to, as is each compressed inner
    /// chunk, and one past it is refused as [`ArrayError::ChunkTooLarge`]
    /// before anything is decompressed (#2804). So is a shard whose codecs
    /// could be asked to write more than twice that, as unsupported.
    ///
    /// The inner grid and each inner chunk are in the array's own axis order,
    /// also when a `transpose` before the sharding codec stored them in
    /// another (#1343). An inner chunk's shape is then the sharding codec's
    /// `chunk_shape` put back in the array's axis order.
    pub fn decode_shard(&self, stored: &[u8]) -> Result<Shard, FieldglassError> {
        let (_, sharding, _) = self.chain.split_at_sharding().ok_or_else(not_shards)?;
        let order = self.chain.shard_order(self.chunk_shape.len())?;
        // The sharding codec was handed the shard in this order, and its
        // inner grid divides that shape. Borrowed, so nothing is allocated,
        // when no `transpose` precedes it.
        let outer = StoredShape::permuted(
            std::borrow::Cow::Borrowed(&self.chunk_shape),
            order.as_deref(),
        );
        let stored = self.unwrap_shard(stored)?;
        let shard = sharding.decode(&stored, &outer, self.dtype.size)?;
        match order {
            None => Ok(shard),
            Some(order) => shard.untransposed(&order, sharding.chunk_shape(), self.dtype.size),
        }
    }

    /// One stored shard as the sharding codec wrote it: the bytes→bytes
    /// codecs after it, such as a `gzip` over the whole shard, undone (#1303),
    /// each held to what the sharding codec can have written. With nothing
    /// after it, as nearly always, the stored object is the shard, read in
    /// place.
    pub(crate) fn unwrap_shard<'a>(
        &self,
        stored: &'a [u8],
    ) -> Result<std::borrow::Cow<'a, [u8]>, FieldglassError> {
        let (_, sharding, after) = self.chain.split_at_sharding().ok_or_else(not_shards)?;
        if after.is_empty() {
            return Ok(std::borrow::Cow::Borrowed(stored));
        }
        let order = self.chain.shard_order(self.chunk_shape.len())?;
        let outer = StoredShape::permuted(
            std::borrow::Cow::Borrowed(&self.chunk_shape),
            order.as_deref(),
        );
        let shard_bytes = self.chunk_bytes()?;
        let bound = sharding.encoded_bound(&outer, self.dtype.size)?;
        Ok(std::borrow::Cow::Owned(crate::codec::unwrap_shard(
            after,
            stored,
            shard_bytes,
            bound,
        )?))
    }

    /// Decode one inner chunk of a shard to its raw element bytes in C order
    /// of the array's own axes (#1123, #1343): read by range, or out of a
    /// shard given whole once [`Self::unwrap_shard`] has undone the codecs
    /// over it.
    pub(crate) fn decode_inner(
        &self,
        stored: &[u8],
        order: Option<&[usize]>,
    ) -> Result<Vec<u8>, FieldglassError> {
        let (_, sharding, _) = self.chain.split_at_sharding().ok_or_else(not_shards)?;
        let raw = sharding.decode_inner(stored, self.dtype.size)?;
        let Some(order) = order else {
            return Ok(raw);
        };
        // The inner chunk shape as the array's axes see it.
        let mut shape = vec![0; order.len()];
        for (&axis, &extent) in order.iter().zip(sharding.chunk_shape()) {
            *shape.get_mut(axis).ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "a transpose order names axis {axis} of a {}-dimensional inner chunk",
                    order.len()
                ))
            })? = extent;
        }
        crate::codec::untranspose(&raw, &shape, order, self.dtype.size)
    }
}

#[cfg(feature = "codecs")]
fn not_shards() -> FieldglassError {
    FieldglassError::WrongLayout(
        "this array's chunks are not shards; decode them with `decode`".to_string(),
    )
}

/// Compiles and runs the README's usage snippet as a doc test, so the crate's
/// front page cannot drift from the API it describes (#539).
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeSnippet;

/// The API this crate keeps internal stays internal (#1076): each
/// `compile_fail` block below must fail to compile. Stable rustdoc does not
/// check the error code a block names, so a block passes on any failure at
/// all. Each is therefore followed by a twin that takes the public route
/// instead and compiles, which is what makes the failing block evidence
/// about the internal name rather than about a typo beside it.
/// Collected only by `cargo test --doc`, like [`ReadmeSnippet`].
///
/// The codecs are internal: a chunk decodes through `ChunkDecoder`. (`base64`
/// and `blosc` stay reachable for two sibling crates, hidden from the docs;
/// see the comment on their `mod` lines.)
///
/// ```compile_fail,E0603
/// use fieldglass_zarr::zstd::decompress;
/// ```
///
/// The public route compiles.
///
/// ```
/// use fieldglass_zarr::ChunkDecoder;
/// ```
#[cfg(doctest)]
struct InternalApi;
