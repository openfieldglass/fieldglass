//! Top-level NetCDF reader. Detects which sub-format we have and dispatches
//! to either the pure-Rust classic header parser or the minimal HDF5
//! superblock probe. See `classic.rs` and `hdf5.rs` for the per-layout work.

use crate::classic::{self, ClassicHeader};
use crate::geometry::{DatasetView, VarView};
use crate::groups::NetcdfGroup;
use crate::hdf5::{self, Hdf5Probe};
use crate::storage::{FetchPlan, VariableStorage};
use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::{ByteRange, ByteSource, SourceIdentity};
#[cfg(doc)]
use fieldglass_core::cf::extract_plane;
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};

/// Which on-disk layout backs a NetCDF file.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub enum NetcdfBacking {
    /// CDF-1 / CDF-2 / CDF-5 — fully parsed at the header level.
    Classic(ClassicHeader),
    /// NetCDF-4 / HDF5. The superblock probe is eager; the dimensions,
    /// variables, and attributes are resolved on demand from the raw bytes via
    /// [`NetcdfReader::hdf5_metadata`] (decision 0003).
    Hdf5(Hdf5Probe),
}

impl NetcdfBacking {
    /// The backing's human-readable name, e.g. `"NetCDF classic (CDF-1)"`.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Classic(h) => match h.version {
                classic::ClassicVersion::Cdf1 => "NetCDF classic (CDF-1)",
                classic::ClassicVersion::Cdf2 => "NetCDF 64-bit offset (CDF-2)",
                classic::ClassicVersion::Cdf5 => "NetCDF 64-bit data (CDF-5)",
            },
            Self::Hdf5(_) => "NetCDF-4 / HDF5",
        }
    }
}

/// Top-level reader. Holds the file's [`ByteSource`] and reads the bytes each
/// call needs through it, so per-variable decode pulls data on demand.
///
/// Opening reads the header and no more: a classic file's header, or an HDF5
/// file's superblock (#950). Everything after that is read when a call asks
/// for it — the HDF5 metadata walk when a view is built, a variable's runs or
/// chunks when it is decoded. Over a buffer each read is a slice; over a
/// source a host fills from a transport, it is what that host has to fetch.
// No `Clone` and no `PartialEq`, deliberately (#556). Over a `Vec` this owns
// the whole file buffer, so a derived `Clone` would duplicate it silently at a
// call site that reads like a cheap copy, and two readers over identical bytes
// are not a comparison anyone needs to make. It is a handle, not a value.
pub struct NetcdfReader<S = Vec<u8>> {
    /// Which on-disk layout the file turned out to be, with whatever the probe
    /// resolved eagerly for it.
    pub(crate) backing: NetcdfBacking,
    source: S,
}

/// Written rather than derived, so a reader over a `dyn ByteSource` a host
/// brought is `Debug` too: the backing is what a reader of this wants, and the
/// file's bytes are not something to print.
impl<S> std::fmt::Debug for NetcdfReader<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetcdfReader")
            .field("backing", &self.backing)
            .finish_non_exhaustive()
    }
}

impl NetcdfReader {
    /// Parse a NetCDF file from raw bytes. See [`Self::from_source`], which
    /// this is over a buffer.
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, FieldglassError> {
        Self::from_source(data)
    }
}

impl<S: ByteSource> NetcdfReader<S> {
    /// Open a NetCDF file through a [`ByteSource`], reading only its header.
    ///
    /// Errors for files that are neither classic CDF nor HDF5, for a classic
    /// header that does not parse, and for an HDF5 superblock that is
    /// truncated, damaged (a version-2 or -3 checksum that does not match, a
    /// size of offsets or lengths HDF5 does not use, a zero Group Leaf Node K
    /// or Group Internal Node K in a version-0 or -1 superblock) or in a form
    /// this build does not read. An HDF5 file succeeds carrying only its
    /// superblock probe, and resolves the rest of its metadata on demand
    /// through [`Self::hdf5_metadata`] or [`Self::view`].
    ///
    /// What it reads (#950): the four-byte magic and then the classic header,
    /// in windows that grow as the header turns out to be long, or the few
    /// fixed offsets an HDF5 signature may sit at and the superblock's first
    /// 76 bytes, taken from the header's first window when that holds what
    /// the probe needs. No variable's data is read.
    ///
    /// # Give the source an identity
    ///
    /// The HDF5 walk memoizes what it has read (object headers, chunk records,
    /// recently decompressed chunks) by file offset, so it serves the memo
    /// only to a source whose [`ByteSource::identity`] says which file it is.
    /// A source that declines is still read correctly, but every call walks
    /// the metadata again and decompresses its chunks afresh. A host reading
    /// over a transport should return
    /// [`SourceIdentity::named`](fieldglass_core::SourceIdentity::named), for
    /// example from the object's URL and its size or ETag.
    pub fn from_source(source: S) -> Result<Self, FieldglassError> {
        // The classic walk's first window holds the magic, so telling a
        // classic file from the rest costs no request of its own (#999). A
        // three-byte "CDF" is no container rather than a truncated header, as
        // it was over a buffer.
        let backing = match classic::try_parse_header_from(&source)? {
            Ok(header) => NetcdfBacking::Classic(header),
            Err(head) => {
                // At byte 0, which that window already holds, or after a
                // userblock (#936). When the window holds the signature, it
                // holds the superblock's first bytes too, and often all the
                // probe needs of them (#2552). Only then: a signature the
                // search finds at 0 was read again, so the window may be
                // another version of the file, one without it.
                let (at, held): (_, &[u8]) = if head.starts_with(&fieldglass_core::HDF5_SIGNATURE) {
                    (Some(0), &head)
                } else {
                    (hdf5::find_signature(&source)?, &[])
                };
                match at {
                    Some(at) => NetcdfBacking::Hdf5(hdf5::probe_at(&source, at, held)?),
                    // The error shows the first bytes, as many as it keeps.
                    None => {
                        return Err(FieldglassError::invalid_magic("CDF or \\x89HDF", &head));
                    }
                }
            }
        };
        Ok(Self { backing, source })
    }

    /// Which on-disk layout the file turned out to be, with whatever the probe
    /// resolved eagerly for it.
    #[must_use]
    pub fn backing(&self) -> &NetcdfBacking {
        &self.backing
    }

    /// The source the reader reads through.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// Decode one variable's values into row-major (C / on-disk order)
    /// `Vec<Option<f64>>` — `Some(v)` for present points, `None` where the
    /// element equals the variable's `_FillValue` or CF `missing_value`, or,
    /// when it has no `_FillValue` or one that is no value of its type (0.5
    /// on an integer, 1e-46 on a `float`), its type's netCDF default fill (`NC_FILL_FLOAT` and
    /// the rest), as `ncdump` and netCDF4-python mask it. A one-byte type has
    /// no default fill masked. A variable that states `_Unsigned = "true"`
    /// (#2550), whose codes stay as their signed type stores them here, has
    /// its stored type's masked (-32767 in a `short`), as netCDF4-python
    /// 1.7.6 masks it (#2612). A sentinel such a variable states past the signed
    /// range, such as 65535 on a `short`, masks the stored value it stands
    /// for, -1, and so does one from 128 to 255 on a `byte` read as unsigned
    /// because its valid range is one of unsigned bytes (#2596). On a
    /// `float`, a sentinel that is no `float` but rounds to one, such as a
    /// `double` 1e20, masks that nearest `float` (#2700). A `_FillValue` or
    /// `missing_value` stated as text on a variable of numbers masks the
    /// number it holds when the CF rule reads it so: one number for a
    /// `_FillValue`, one or more for a `missing_value`, and nothing else
    /// (#2719). The default
    /// fill is matched by value, so a value
    /// that was written and equals it is masked as well, as netCDF4-python
    /// reads it. Every entry of a `missing_value` is masked, as the CF rule
    /// masks it (#2782), and a 64-bit integer variable is compared as
    /// integers (#2496).
    ///
    /// **These are the raw on-disk codes.** Masking the sentinels is the only
    /// thing done to them: the CF `scale_factor` / `add_offset` / `valid_range`
    /// mask-and-scale is a separate stage, so a packed field (scaled `int16`, as
    /// GOES / MERRA-2 / ERA5 store it) comes back as integer codes, not physical
    /// units, and an `_Unsigned` variable as its signed codes. Use
    /// [`Self::decode_variable_physical`] to get both stages in one call, or
    /// [`Self::decode_plane`] to also pick a 2-D plane out of an N-D
    /// variable.
    ///
    /// For HDF5 / NetCDF-4 backings a "variable" is any dataset in the file
    /// (nested groups included, #219), indexed in the same whole-file depth-first
    /// order [`Self::variable_shape`] uses. Datasets
    /// stored with a Data Layout the reader doesn't decode yet (e.g. a
    /// version-4 chunk index) return [`FieldglassError::UnsupportedSection`].
    pub fn decode_variable_raw(
        &self,
        var_index: usize,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        match &self.backing {
            NetcdfBacking::Classic(header) => {
                classic::decode_variable_raw_from(header, &self.source, var_index)
            }
            NetcdfBacking::Hdf5(probe) => {
                let file = probe.addressed(&self.source);
                let dataset = Hdf5Dataset::find(&file, probe, var_index)?;
                dataset.named(&file, probe, |name| {
                    hdf5::values::read_dataset_values(&file, dataset.address, probe, name)
                })
            }
        }
    }

    /// Decode part of one variable: `region` holds one half-open element range
    /// per dimension, in declared order, and the values come back in the
    /// region's C order, masked as [`Self::decode_variable_raw`] masks them
    /// (#939).
    ///
    /// Reads only the region. A classic variable reads the bytes of its runs; a
    /// chunked NetCDF-4 variable decompresses the chunks the region overlaps
    /// and no others. So a plane of a large variable costs the plane, plus the
    /// chunks it covers, rather than the variable — which is what makes one
    /// that is too large to read whole drawable. Every value equals the one
    /// [`Self::decode_variable_raw`] holds at the same position.
    ///
    /// The variable's shape is [`Self::variable_shape`].
    /// For a NetCDF-4 variable that is the dataset's own extent, and the
    /// listing can make the variable longer: an unlimited dimension is as
    /// long as the longest variable on it (#2433).
    /// [`NetcdfArrays`](crate::NetcdfArrays) reads the listed shape,
    /// through its `ArraySource::read_region`.
    ///
    /// # Errors
    ///
    /// A region of the wrong rank
    /// ([`ArrayError::WrongRank`](fieldglass_core::array::ArrayError::WrongRank)),
    /// past the variable's shape
    /// ([`ArrayError::PointOutOfRange`](fieldglass_core::array::ArrayError::PointOutOfRange)),
    /// with a range that runs backward ([`FieldglassError::InvalidRequest`]),
    /// or of more than [`fieldglass_core::MAX_FIELD_POINTS`] elements, and
    /// anything a whole decode of the variable would refuse for its type or
    /// storage.
    pub fn decode_region_raw(
        &self,
        var_index: usize,
        region: &[std::ops::Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        match &self.backing {
            NetcdfBacking::Classic(header) => {
                classic::decode_region_raw_from(header, &self.source, var_index, region)
            }
            NetcdfBacking::Hdf5(probe) => {
                let file = probe.addressed(&self.source);
                let dataset = Hdf5Dataset::find(&file, probe, var_index)?;
                dataset.named(&file, probe, |name| {
                    hdf5::values::read_dataset_region(&file, dataset.address, probe, name, region)
                })
            }
        }
    }

    /// [`Self::decode_region_raw`] over the shape the view lists the variable
    /// with, `listed` (#2433). A NetCDF-4 variable on an unlimited dimension
    /// is listed as long as the longest variable on it, which may be longer
    /// than its own dataset, and reads past the dataset as netCDF-C reads
    /// it: as its fill value, masked as any value is (#2496). A classic
    /// variable's shape is the one listed, so it
    /// reads as [`Self::decode_region_raw`] reads it.
    ///
    /// `listed` is asked for only by a NetCDF-4 read past the dataset's own
    /// extent, so a read inside it allocates nothing more.
    pub(crate) fn decode_region_listed(
        &self,
        var_index: usize,
        listed: impl FnOnce() -> Vec<u64>,
        region: &[std::ops::Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        match &self.backing {
            NetcdfBacking::Classic(_) => self.decode_region_raw(var_index, region),
            NetcdfBacking::Hdf5(probe) => {
                let file = probe.addressed(&self.source);
                let dataset = Hdf5Dataset::find(&file, probe, var_index)?;
                // Asked for at most once, though a read may be run twice.
                let mut listed = Some(listed);
                let mut shape: Option<Vec<u64>> = None;
                let mut listed = || {
                    shape
                        .get_or_insert_with(|| listed.take().map_or_else(Vec::new, |f| f()))
                        .clone()
                };
                dataset.named(&file, probe, |name| {
                    hdf5::values::read_dataset_region_listed(
                        &file,
                        dataset.address,
                        probe,
                        name,
                        &mut listed,
                        region,
                    )
                })
            }
        }
    }

    /// Resolve a NetCDF-4 / HDF5 file's metadata — named dimensions, variables
    /// with ordered dimension lists, and global attributes — across the whole
    /// file, descending into nested groups (#219, variables path-qualified as
    /// `/GROUP/name`), by reading the dimension-scale convention (decision 0003).
    ///
    /// Errors with [`FieldglassError::WrongLayout`] for a classic backing, which
    /// has no HDF5 metadata to resolve — a distinct condition from a failure to
    /// parse, and one a caller that matched on [`Self::backing`] first cannot
    /// reach. Otherwise errors for HDF5 layouts outside the decoded subset and
    /// for damage to the structures the listing walks. A single *dataset*
    /// whose datatype is outside that subset is not one of them: it is
    /// skipped and listed in
    /// [`hdf5::dimensions::Hdf5Metadata::unsupported`] (#550). Nor is one
    /// whose dataspace or datatype message is damaged, listed there as
    /// unreadable metadata (#2331), nor an object whose header, attribute
    /// storage or data layout is damaged, or a nested group whose links are
    /// (#2403).
    pub fn hdf5_metadata(&self) -> Result<hdf5::dimensions::Hdf5Metadata, FieldglassError> {
        self.hdf5_metadata_with_unread().map(|(meta, _)| meta)
    }

    /// [`Self::hdf5_metadata`], with the attributes it could not read on the
    /// objects it still describes (#1604): see
    /// [`AttributesNotRead`](hdf5::dimensions::AttributesNotRead). The same
    /// walk, so it costs no more. It also names the listed variables a read
    /// cannot decode for their filter pipeline (#1855), data layout or
    /// external storage (#2444):
    /// [`AttributesNotRead::undecodable`](hdf5::dimensions::AttributesNotRead::undecodable).
    ///
    /// # Errors
    ///
    /// As [`Self::hdf5_metadata`].
    pub fn hdf5_metadata_with_unread(
        &self,
    ) -> Result<
        (
            hdf5::dimensions::Hdf5Metadata,
            hdf5::dimensions::AttributesNotRead,
        ),
        FieldglassError,
    > {
        match &self.backing {
            NetcdfBacking::Hdf5(probe) => {
                hdf5::dimensions::resolve_with_unread(&probe.addressed(&self.source), probe)
            }
            NetcdfBacking::Classic(_) => Err(FieldglassError::WrongLayout(
                "hdf5_metadata is only for the NetCDF-4 / HDF5 backing".into(),
            )),
        }
    }

    /// Runtime shape of a variable in declared (C) order. For classic backings
    /// the record dimension resolves to `numrecs`; for HDF5 it is the dataset's
    /// current dataspace dimensions (empty for a scalar).
    ///
    /// For a NetCDF-4 variable this is the dataset's own extent, which can be
    /// shorter than the shape the listing gives it: an unlimited dimension is
    /// as long as the longest variable on it (#2433).
    /// [`NetcdfArrays`](crate::NetcdfArrays) reads the listed shape, through
    /// its `ArraySource::read_region`.
    pub fn variable_shape(&self, var_index: usize) -> Result<Vec<u64>, FieldglassError> {
        match &self.backing {
            NetcdfBacking::Classic(header) => classic::variable_shape(header, var_index),
            NetcdfBacking::Hdf5(probe) => {
                let file = probe.addressed(&self.source);
                let addr = hdf5_dataset_address(&file, probe, var_index)?;
                let shape = hdf5::dataset::describe(&file, addr, probe)?;
                Ok(shape.dataspace.dims)
            }
        }
    }

    /// Every group in the file with its own attributes (#2059): the root
    /// first, as `/`, then each nested NetCDF-4 group by its full path
    /// (`/PRODUCT`, `/PRODUCT/SUPPORT_DATA`), depth first with each group's
    /// children in name order, the order [`Self::decode_variable_raw`]
    /// numbers the variables in. A classic file has the root group alone,
    /// holding its global attributes.
    ///
    /// The root's attributes are the view's
    /// [`global_attrs`](DatasetView::global_attrs), and its
    /// [`attributes_not_read`](NetcdfGroup::attributes_not_read) is what
    /// [`AttributesNotRead::global`](hdf5::dimensions::AttributesNotRead::global)
    /// says. A group reached by two hard links is listed once, under the path
    /// it is first reached by.
    ///
    /// For a NetCDF-4 file this walks the group tree and reads each group's
    /// attributes, which the view never reads but for the root's.
    ///
    /// # Errors
    ///
    /// For a NetCDF-4 file, where [`Self::hdf5_metadata`] fails to walk the
    /// file: a group layout outside the decoded subset, a block two groups
    /// share, or a listing past its caps. A group whose string attributes
    /// do not fit the listing's text budget, or are damaged, is listed
    /// without them, and says so.
    pub fn groups(&self) -> Result<Vec<NetcdfGroup>, FieldglassError> {
        match &self.backing {
            NetcdfBacking::Classic(header) => Ok(vec![NetcdfGroup::new(
                "/".to_string(),
                header
                    .global_attributes
                    .iter()
                    .map(crate::geometry::classic_attribute)
                    .collect(),
                None,
            )]),
            NetcdfBacking::Hdf5(probe) => {
                let file = probe.addressed(&self.source);
                Ok(hdf5::dimensions::group_listing(&file, probe)?
                    .into_iter()
                    .map(|(path, attributes, not_read)| {
                        NetcdfGroup::new(
                            path,
                            attributes
                                .iter()
                                .map(crate::geometry::hdf5_attribute)
                                .collect(),
                            not_read,
                        )
                    })
                    .collect())
            }
        }
    }

    /// How variable `var_index` is stored (#2059): its current and maximum
    /// shapes, with each unlimited axis marked, its layout (contiguous,
    /// chunked with the chunk shape, compact, or a classic record
    /// variable's interleaved slabs), and the filters its chunks pass
    /// through, by id and name.
    ///
    /// Read from the variable's header alone, without its data, and for any
    /// variable the index names, a NetCDF-4 dataset left out of the view for
    /// its datatype included
    /// ([`UnsupportedVariable::decode_index`](hdf5::dimensions::UnsupportedVariable::decode_index)).
    ///
    /// # Errors
    ///
    /// An index past the variable count, a layout this reader does not
    /// decode, values stored in external files (#2444), and a dataspace that
    /// does not parse, such as one whose current extent passes its maximum
    /// (#2399); a read of the variable refuses each too.
    pub fn variable_storage(&self, var_index: usize) -> Result<VariableStorage, FieldglassError> {
        match &self.backing {
            NetcdfBacking::Classic(header) => classic::variable_storage(header, var_index),
            NetcdfBacking::Hdf5(probe) => {
                let file = probe.addressed(&self.source);
                let addr = hdf5_dataset_address(&file, probe, var_index)?;
                let (dataspace, layout, pipeline) = hdf5::dataset::storage(&file, addr, probe)?;
                Ok(crate::storage::hdf5_storage(dataspace, &layout, pipeline))
            }
        }
    }

    /// The byte ranges [`Self::decode_variable_raw`] fetches for variable
    /// `var_index` (#2059), in the order it fetches them: the batch it hands
    /// to [`ByteSource::prefetch`] before it reads.
    ///
    /// Built by the same planner as the read. A classic fixed variable is one
    /// range and a record variable one range per record; a NetCDF-4 dataset
    /// is its contiguous run, or one range per distinct stored chunk. A
    /// compact dataset, or storage nothing was written to, fetches nothing.
    /// Every range lies inside the source: the plan is refused where the read
    /// would refuse a range past its end.
    ///
    /// A NetCDF-4 plan walks the variable's header and chunk index, which a
    /// read reads first, through the source: the plan is of the data, not of
    /// that metadata. A read fetches this plan less any chunk the file's memo
    /// still holds decompressed from an earlier read.
    ///
    /// The whole variable is [`Self::variable_shape`].
    /// For a NetCDF-4 variable that is the dataset's own extent, and the
    /// listing can make the variable longer: an unlimited dimension is as
    /// long as the longest variable on it (#2433).
    /// [`NetcdfArrays`](crate::NetcdfArrays) reads the listed shape,
    /// through its `ArraySource::read_region`.
    ///
    /// # Errors
    ///
    /// Where the read refuses before it fetches: an index past the variable
    /// count, a text variable, a whole variable past the read budget, a
    /// layout or chunk index the read refuses, values stored in external
    /// files (#2444), and attributes the read can't
    /// list for the variable's fill values. A filter this build does not
    /// decode is not refused: the read fetches these bytes, then refuses
    /// ([`AttributesNotRead::undecodable`](hdf5::dimensions::AttributesNotRead::undecodable)
    /// names those variables).
    pub fn fetch_plan(&self, var_index: usize) -> Result<FetchPlan, FieldglassError> {
        self.plan(var_index, None)
    }

    /// The byte ranges [`Self::decode_region_raw`] fetches for `region` of
    /// variable `var_index` (#2059), in the order it fetches them: one
    /// half-open element range per dimension, in declared order.
    ///
    /// [`Self::fetch_plan`] for part of a variable, by the planner the region
    /// read uses: a classic variable's runs, or a NetCDF-4 dataset's runs or
    /// the distinct stored chunks the region overlaps. What a host reading a
    /// slice over a transport fetches, so it can fetch it first, or say what
    /// the slice will cost.
    ///
    /// The region is checked against [`Self::variable_shape`].
    /// For a NetCDF-4 variable that is the dataset's own extent, and the
    /// listing can make the variable longer: an unlimited dimension is as
    /// long as the longest variable on it (#2433).
    /// [`NetcdfArrays`](crate::NetcdfArrays) reads the listed shape,
    /// through its `ArraySource::read_region`.
    ///
    /// # Errors
    ///
    /// As [`Self::fetch_plan`], and as [`Self::decode_region_raw`] refuses a
    /// region: the wrong rank, past the variable's shape, with a range that
    /// runs backward, or of more than [`fieldglass_core::MAX_FIELD_POINTS`]
    /// elements, each as the kind that method names.
    pub fn region_fetch_plan(
        &self,
        var_index: usize,
        region: &[std::ops::Range<u64>],
    ) -> Result<FetchPlan, FieldglassError> {
        self.plan(var_index, Some(region))
    }

    /// [`Self::fetch_plan`] (`region` is `None`) or [`Self::region_fetch_plan`].
    fn plan(
        &self,
        var_index: usize,
        region: Option<&[std::ops::Range<u64>]>,
    ) -> Result<FetchPlan, FieldglassError> {
        let ranges = match &self.backing {
            NetcdfBacking::Classic(header) => match region {
                None => classic::fetch_plan(header, var_index, self.source.size())?,
                Some(region) => {
                    classic::region_fetch_plan(header, var_index, region, self.source.size())?
                }
            },
            NetcdfBacking::Hdf5(probe) => {
                let file = probe.addressed(&self.source);
                let dataset = Hdf5Dataset::find(&file, probe, var_index)?;
                let ranges = dataset.named(&file, probe, |name| {
                    hdf5::values::dataset_plan(&file, dataset.address, probe, name, region)
                })?;
                // The read fetches through the superblock-relative view, so
                // its ranges are moved by the base address to be the file's.
                ranges
                    .into_iter()
                    .map(|r| file.absolute(r))
                    .collect::<Result<_, _>>()?
            }
        };
        Ok(FetchPlan::new(ranges))
    }

    /// The neutral [`DatasetView`] of this file's dimensions, variables, and
    /// global attributes, built from whichever backing it has. The one call
    /// replaces matching on [`Self::backing`] and picking `from_classic` /
    /// `from_hdf5` by hand — a host that does not care which layout it opened
    /// should not have to name both.
    ///
    /// Fallible only for the HDF5 backing, whose metadata is resolved lazily and
    /// can fail on a layout outside the decoded subset (decision 0003). A host
    /// that wants to keep going on that failure — showing the format-level
    /// metadata with no slice picker — can take `DatasetView::default()`, the
    /// empty view. One dataset carrying an undecodable *datatype* is not such a
    /// failure: the view holds every other variable and names that one in
    /// [`DatasetView::unsupported`] (#550). Nor is one whose dataspace or
    /// datatype message is damaged (#2331), nor an object whose header,
    /// attribute storage or data layout is damaged (#2403).
    pub fn view(&self) -> Result<DatasetView, FieldglassError> {
        self.view_with_unread().map(|(view, _)| view)
    }

    /// [`Self::view`], with the attributes it could not read on the
    /// variables and globals it still holds (#1604): a NetCDF-4 variable
    /// whose `units` or `calendar` was lost, which the view still lists
    /// without it (#1681), or a global attribute past the text budget.
    /// Always empty for a classic file, whose header holds every attribute
    /// whole. The same walk as [`Self::view`], so it costs no more. Its
    /// [`undecodable`](hdf5::dimensions::AttributesNotRead::undecodable)
    /// names the variables in the view a read cannot decode for their filter
    /// pipeline (#1855), data layout or external storage (#2444), empty for a
    /// classic file.
    ///
    /// # Errors
    ///
    /// As [`Self::view`].
    pub fn view_with_unread(
        &self,
    ) -> Result<(DatasetView, hdf5::dimensions::AttributesNotRead), FieldglassError> {
        match &self.backing {
            NetcdfBacking::Classic(header) => {
                Ok((DatasetView::from_classic(header), Default::default()))
            }
            NetcdfBacking::Hdf5(_) => {
                let (meta, unread) = self.hdf5_metadata_with_unread()?;
                Ok((DatasetView::from_hdf5(&meta), unread))
            }
        }
    }

    /// Decode one variable into CF **physical** units:
    /// [`Self::decode_variable_raw`] followed by the mask-and-scale its own
    /// attributes call for ([`VarView::unpack`]). This is what a caller reading
    /// a packed field almost always wants; the raw method is the stage below it.
    ///
    /// Resolves [`Self::view`] to reach the attributes, which for the HDF5
    /// backing walks every dataset. A caller decoding many variables should
    /// hold one view and take [`Self::decode_plane`] per variable, which also
    /// reads only the plane rather than the whole variable.
    ///
    /// The view is resolved before the decode so that a refusal costs
    /// nothing.
    ///
    /// # Errors
    ///
    /// What the view refuses; a dataset the view left out, for its type, for
    /// damage or for a limit of this reader, as
    /// [`LeftOut::refusal`](fieldglass_core::array::LeftOut::refusal) words
    /// it ([`FieldglassError::Parse`] for damage,
    /// [`FieldglassError::UnsupportedSection`] otherwise);
    /// [`FieldglassError::OutOfRange`] past the last variable, as
    /// [`Self::decode_variable_raw`] refuses it;
    /// [`FieldglassError::InvalidRequest`] for any other index the view has no
    /// variable for: a NetCDF-4 pure-dimension placeholder, which carries no
    /// attributes and so has no physical form, and which the raw method
    /// still reads. Then whatever the raw decode refuses.
    pub fn decode_variable_physical(
        &self,
        var_index: usize,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let view = self.view()?;
        let Some(var) = view.var(var_index) else {
            // A dataset the view left out, for its type, for damage or for
            // a limit of this reader, is refused for that (#2697): its shape
            // may read when its attributes do not.
            if let Some(refusal) = view.left_out_refusal(var_index) {
                return Err(refusal);
            }
            // An index past the last variable is refused as the raw decode
            // refuses it. What is left is a dataset that reads and is no
            // variable: a pure-dimension placeholder.
            self.variable_shape(var_index)?;
            return Err(FieldglassError::invalid_request(format!(
                "decode index {var_index} is a dataset with no variable, such as a NetCDF-4 \
                 dimension, so it has no CF attributes to unpack with; read it with \
                 decode_variable_raw"
            )));
        };
        Ok(var.unpack(&self.decode_variable_raw(var_index)?))
    }

    /// Decode one 2-D plane of a variable in CF physical units — the whole chain
    /// in one call, in the order it has to run: read the plane, then the CF
    /// mask-and-scale.
    ///
    /// `y_dim` / `x_dim` are axis positions within the variable's declared (C)
    /// dimension order, and `fixed` holds one index per dimension for the axes
    /// neither of them names (its entries for `y_dim` and `x_dim` are ignored),
    /// exactly as [`extract_plane`] takes them, and the output is what
    /// [`extract_plane`] returns from the whole variable: row-major over the
    /// picked plane, `nj` rows of `ni` values.
    ///
    /// Reads the plane alone through [`Self::decode_region_raw`] (#939), so it
    /// costs one plane whatever the variable's size, and a caller pulling many
    /// planes out of one variable needs no decode of its own to hold.
    ///
    /// The plane is cut from [`Self::variable_shape`].
    /// For a NetCDF-4 variable that is the dataset's own extent, and the
    /// listing can make the variable longer: an unlimited dimension is as
    /// long as the longest variable on it (#2433).
    /// [`NetcdfArrays`](crate::NetcdfArrays) reads the listed shape,
    /// through its `ArraySource::read_region`.
    ///
    /// Takes the [`VarView`] rather than a bare index because the CF attributes
    /// live on it: passing it in is what keeps this from re-resolving the view
    /// per call.
    pub fn decode_plane(
        &self,
        var: &VarView,
        y_dim: usize,
        x_dim: usize,
        fixed: &[usize],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let shape = self.variable_shape(var.decode_index)?;
        let plane = fieldglass_core::cf::read_plane(&shape, y_dim, x_dim, fixed, |region| {
            self.decode_region_raw(var.decode_index, region)
        })?;
        Ok(crate::geometry::cf_rule(&var.array).apply_owned(plane))
    }
}

/// A source that notes whether a read of it failed, for a walk that goes on
/// past what it cannot read and must still know whether it saw the whole file
/// (#2477). The failure is noted here, at the source, and not from the error
/// the walk ends with: the walk goes on past an object it cannot read, so the
/// error it ends with need not be the one a read gave.
struct Watched<S> {
    source: S,
    failed: AtomicBool,
}

impl<S> Watched<S> {
    /// Note a source that failed, as against a range the file should not have
    /// named, which fails the same way on every read.
    fn note<T>(&self, read: Result<T, FieldglassError>) -> Result<T, FieldglassError> {
        if let Err(e) = &read
            && e.is_source_failure()
        {
            self.failed.store(true, Ordering::Relaxed);
        }
        read
    }
}

impl<S: ByteSource> ByteSource for Watched<S> {
    fn size(&self) -> u64 {
        self.source.size()
    }

    fn identity(&self) -> Option<SourceIdentity> {
        self.source.identity()
    }

    fn prefetch(&self, ranges: &[ByteRange]) -> Result<(), FieldglassError> {
        self.note(self.source.prefetch(ranges))
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let read = self.note(self.source.read(range));
        // A source that serves short answers `Ok` with fewer bytes; the
        // `ShortRead` is built by whoever reads through it, past this seam.
        if read.as_ref().is_ok_and(|got| got.len() as u64 != range.len) {
            self.failed.store(true, Ordering::Relaxed);
        }
        read
    }
}

impl<S: ByteSource> NetcdfReader<S> {
    /// The findings of `vars`, a view of this file's variables: each
    /// floating-point datatype this reader read past a fault in (#2413),
    /// one finding per fault. First each listed HDF5 variable's own type,
    /// then the attributes on it, in the view's order; then the attributes
    /// on each group, the root first. Then each group that tracks the
    /// creation order of its links when some link states none, whose
    /// links are read by name (#2752), in the order the walk meets them.
    /// Empty for a classic file, whose types and groups have no such
    /// fields.
    ///
    /// Made from the messages the listing read: the walk of the datasets and
    /// each object header come from the probe's memo, and are read again only
    /// for a source that gives no identity; the groups are walked again.
    /// An object whose header or attributes cannot be read again here was
    /// read when the view was built, and gives no finding.
    ///
    /// Beside them, whether the walk is complete: `false` when a read of the
    /// source failed or came back short during it, so the list may be short or empty and the
    /// next walk may give more. An object skipped for what the file holds
    /// does not count, since every walk skips it.
    /// [`NetcdfArrays`](crate::NetcdfArrays) keeps a complete answer only.
    pub(crate) fn float_findings(&self, vars: &[VarView]) -> (Vec<fieldglass_core::Finding>, bool) {
        use crate::rules::{Owner, Repair};
        let NetcdfBacking::Hdf5(probe) = &self.backing else {
            return (Vec::new(), true);
        };
        let file = Watched {
            source: probe.addressed(&self.source),
            failed: AtomicBool::new(false),
        };
        let complete = || !file.failed.load(Ordering::Relaxed);
        let Ok(children) = hdf5::group::all_children(&file, probe) else {
            return (Vec::new(), complete());
        };
        // Indexed by `decode_index`, so an object the listing could not read
        // keeps its slot (#2488).
        let datasets: Vec<u64> = children
            .dataset_slots()
            .map(|c| c.object_header_address)
            .collect();
        let mut reads = hdf5::shared::SharedReads::default();
        let mut repairs = Vec::new();
        // The attributes on the object at `address`, read as the listing
        // reads them, that were read past a fault.
        // The signature names the one lifetime a repair keeps: the view's,
        // which its variable names borrow. A group's path is the walk's, and
        // borrowed only for the call.
        fn for_owners<'v, F: Fn(u64, &Owner<'v, '_>, &mut Vec<Repair<'v>>)>(f: F) -> F {
            f
        }
        let on_object = for_owners(|address, owner, repairs| {
            let mut claimed = hdf5::source::ClaimedRanges::default();
            if let Ok(bodies) =
                hdf5::attribute::message_bodies_in(&file, address, probe, &mut claimed)
            {
                let mut heap = hdf5::attribute::HeapText::numbers_only(&file, probe);
                for (name, datatype, found) in
                    hdf5::attribute::float_repairs_in(&bodies.messages, &mut heap)
                {
                    repairs.extend(Repair::each(owner, Some(&name), &datatype, found));
                }
            }
        });
        for var in vars {
            let Some(&address) = datasets.get(var.decode_index) else {
                continue;
            };
            // The listing leaves such an object out, so its own view names no
            // variable there; a view built by hand may. It is no variable
            // read, and may be a group whose header reads, whose attributes
            // are no variable's.
            if children.unreadable(address).is_some() {
                continue;
            }
            let owner = Owner::Variable(var.name());
            if let Ok(header) = probe.header(&file, address)
                && let Some(Ok(body)) = hdf5::shared::find(
                    &file,
                    probe,
                    &header,
                    hdf5::shared::MSG_DATATYPE,
                    &mut reads,
                )
                && let Ok((datatype, found)) = hdf5::datatype::decode_repairing(&body)
            {
                repairs.extend(Repair::each(&owner, None, &datatype, found));
            }
            on_object(address, &owner, &mut repairs);
        }
        // Visited rather than listed: a deep chain's paths are never all
        // held at once (#2752).
        let _ = hdf5::group::visit_groups(&file, probe, |path, address| {
            on_object(address, &Owner::Group(path), &mut repairs);
        });
        let mut findings = fieldglass_core::listed(
            &repairs,
            |r| (r.rule(), fieldglass_core::ReaderAction::Repaired),
            Repair::finding,
        );
        // A path is built only for a finding that is listed.
        findings.extend(fieldglass_core::listed(
            children.unordered_groups(),
            |_| {
                (
                    &crate::rules::LINK_CREATION_ORDER,
                    fieldglass_core::ReaderAction::Repaired,
                )
            },
            |&group| crate::rules::UnorderedGroup(children.shown_group_path(group)).finding(),
        ));
        (findings, complete())
    }
}

/// The `var_index`-th HDF5 dataset, in the whole-file depth-first order
/// (groups excluded, committed datatypes excluded). This is the identical order
/// [`hdf5::dimensions::resolve`] walks, so a variable's `decode_index` from the
/// resolved metadata indexes here directly — including variables in nested
/// groups (#219).
struct Hdf5Dataset {
    /// The listing the dataset is in, held for its name.
    children: std::sync::Arc<hdf5::group::Children>,
    var_index: usize,
    /// Its object-header address.
    address: u64,
}

impl Hdf5Dataset {
    /// An object whose header could not be read holds a slot too, as it may
    /// be a dataset, and is refused with its header's error (#2403).
    fn find<S: ByteSource + ?Sized>(
        file: &S,
        probe: &hdf5::Hdf5Probe,
        var_index: usize,
    ) -> Result<Self, FieldglassError> {
        let children = hdf5::group::all_children(file, probe)?;
        // The bound is the dataset count rather than the child count, because
        // that is the list `var_index` addresses; walking the filter again is
        // cheaper than the traversal that produced it.
        let Some(c) = children.dataset_slot(var_index) else {
            return Err(FieldglassError::out_of_range(
                var_index,
                children.dataset_slots().count(),
            ));
        };
        let address = c.object_header_address;
        if let Some(unreadable) = children.unreadable(address) {
            return Err(unreadable.error());
        }
        Ok(Self {
            children,
            var_index,
            address,
        })
    }

    /// The dataset's HDF5 path, which the listing gives the variable as its
    /// name unless the path has netCDF-C's `_nc4_non_coord_` ([`Self::named`]).
    fn path(&self) -> &str {
        self.children
            .dataset_slot(self.var_index)
            .map_or("", |c| c.name.as_str())
    }

    /// `read`, given the name the listing gives the variable (#2768). A
    /// read names the variable only in an error, and the name is the
    /// dataset's path unless its last segment has netCDF-C's
    /// `_nc4_non_coord_`, when finding it means reading the group's other
    /// datasets. So the read is given the path, and only an error that
    /// names it is made again: when the listing gives the variable another
    /// name, the read is run again under that one. A read that succeeds
    /// reads nothing more.
    fn named<T, S: ByteSource + ?Sized>(
        &self,
        file: &S,
        probe: &hdf5::Hdf5Probe,
        mut read: impl FnMut(&str) -> Result<T, FieldglassError>,
    ) -> Result<T, FieldglassError> {
        let path = self.path();
        let first = read(path);
        let Err(e) = &first else {
            return first;
        };
        if e.location().and_then(|l| l.variable.as_deref()) != Some(path) {
            return first;
        }
        let Some(child) = self.children.dataset_slot(self.var_index) else {
            return first;
        };
        // A failed read of the other datasets keeps the error as made.
        let listed = hdf5::dimensions::listed_name(file, probe, child, |path| {
            self.children
                .dataset_slots()
                .find(|other| other.name == path)
        });
        match listed {
            Ok(Some(name)) => read(&name),
            _ => first,
        }
    }
}

/// The object-header address of [`Hdf5Dataset::find`].
fn hdf5_dataset_address<S: ByteSource + ?Sized>(
    file: &S,
    probe: &hdf5::Hdf5Probe,
    var_index: usize,
) -> Result<u64, FieldglassError> {
    Hdf5Dataset::find(file, probe, var_index).map(|d| d.address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_magic() {
        let err = NetcdfReader::from_bytes(b"NOTANCDF".to_vec()).unwrap_err();
        assert!(matches!(err, FieldglassError::InvalidMagic { .. }));
    }
}
