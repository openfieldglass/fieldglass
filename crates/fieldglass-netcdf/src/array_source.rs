//! A NetCDF file as an [`ArraySource`] (#704).
//!
//! The array-level IO seam every container of named arrays presents
//! (ADR-0010's amendment to decision 3). A Zarr store reaches it by spelling
//! chunk keys; this reaches it the way this crate always has — the classic
//! header's offsets or the HDF5 chunk index, over the file's bytes — and above
//! it nothing needs to know which: CF placement, the renderable list and
//! `Session` are written once, in `fieldglass-core` and the umbrella.
//!
//! # Names
//!
//! Every variable keeps the name the [`DatasetView`] gives it, except that a
//! nested NetCDF-4 variable's leading `/` is dropped: the view spells it
//! `/PRODUCT/latitude`, the way HDF5 paths read, and a Zarr store's
//! [`Group::arrays_qualified`] spells the same position `PRODUCT/latitude`. Two
//! containers presenting one shape of file should present one spelling, so this
//! is where they are made to agree. A root-level variable has no `/` in either.

use std::borrow::Borrow;
use std::marker::PhantomData;
use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{ArraySource, Group, LeftOut, UnreadAttributeNames};
use fieldglass_core::bytes::ByteSource;

use crate::geometry::DatasetView;
use crate::hdf5::dimensions::AttributesNotRead;
use crate::reader::NetcdfReader;

/// A name as [`NetcdfArrays`] presents it: the view's, less a leading `/`.
///
/// The one spelling of a variable or dimension a host shows, for everything a
/// host reads around the array model as well as through it: the file page's
/// tables come from [`NetcdfReader::hdf5_metadata`], which keeps the HDF5 path
/// (`/PRODUCT/qa_value`), and must name it as the render panel does
/// (`PRODUCT/qa_value`) or one file reads two ways (#1231).
///
/// ```
/// use fieldglass_netcdf::presented_name;
///
/// assert_eq!(presented_name("/PRODUCT/SUPPORT_DATA/surface_altitude"), "PRODUCT/SUPPORT_DATA/surface_altitude");
/// assert_eq!(presented_name("time"), "time");
/// ```
pub fn presented_name(name: &str) -> &str {
    name.strip_prefix('/').unwrap_or(name)
}

/// A NetCDF file's variables as an [`ArraySource`].
///
/// Generic over whether it owns its reader and view or borrows them, so one
/// implementation serves both a `Session` that keeps the file open (owned) and
/// this crate's own [`NetcdfReader::slice_placement`] family, which is handed
/// a view it must not rebuild (borrowed). `S` is the source the reader reads
/// through (#950): a buffer by default, or whatever [`ByteSource`] a host
/// opened the reader over.
pub struct NetcdfArrays<R = NetcdfReader, V = DatasetView, S = Vec<u8>> {
    reader: R,
    view: V,
    group: Group,
    /// What the view's variables and globals lost (#1604), keyed by the
    /// names this presents. Empty unless [`Self::open`] or
    /// [`Self::with_unread`] filled it.
    unread: AttributesNotRead,
    /// [`ArraySource::findings`], kept once a walk for them is complete:
    /// it reads every group's attributes again (#2413). A walk a read of
    /// the source failed in is not kept (#2477).
    findings: std::sync::OnceLock<Vec<fieldglass_core::Finding>>,
    /// [`ArraySource::array`] over `group`, which a listing asks of every
    /// variable many times (#2495).
    index: fieldglass_core::ArrayIndex,
    /// `S` is named by `R`'s bound and nowhere in the fields, so it is held
    /// here; `fn() -> S` keeps it from asking anything of `S` itself.
    source: PhantomData<fn() -> S>,
}

/// Written rather than derived, so the bound is on the reader and view a
/// caller can see and not on `S`: a `dyn ByteSource` is not `Debug`.
impl<R: std::fmt::Debug, V: std::fmt::Debug, S> std::fmt::Debug for NetcdfArrays<R, V, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetcdfArrays")
            .field("reader", &self.reader)
            .field("view", &self.view)
            .field("group", &self.group)
            .field("unread", &self.unread)
            .finish()
    }
}

impl<S: ByteSource> NetcdfArrays<NetcdfReader<S>, DatasetView, S> {
    /// Open a reader's variables, resolving its view once, with what it
    /// could not read of their attributes (#1604).
    ///
    /// # Errors
    ///
    /// Where [`NetcdfReader::view`] does: an HDF5 layout outside the decoded
    /// subset.
    pub fn open(reader: NetcdfReader<S>) -> Result<Self, FieldglassError> {
        let (view, unread) = reader.view_with_unread()?;
        Ok(Self::new(reader, view).with_unread(unread))
    }
}

impl<S: ByteSource, R: Borrow<NetcdfReader<S>>, V: Borrow<DatasetView>> NetcdfArrays<R, V, S> {
    /// Present `reader`'s variables as `view` describes them.
    pub fn new(reader: R, view: V) -> Self {
        let mut group = view.borrow().group();
        for array in &mut group.arrays {
            array.name = presented_name(&array.name).to_string();
            for dim in &mut array.dimensions {
                *dim = presented_name(dim).to_string();
            }
        }
        for dim in &mut group.dimensions {
            dim.name = presented_name(&dim.name).to_string();
        }
        Self {
            reader,
            view,
            group,
            unread: AttributesNotRead::default(),
            findings: std::sync::OnceLock::new(),
            index: fieldglass_core::ArrayIndex::new(),
            source: PhantomData,
        }
    }

    /// These arrays, reporting what the view lost of their attributes, as
    /// [`NetcdfReader::view_with_unread`] gave it beside `view` (#1604).
    /// [`Self::new`] reports nothing lost, since a view alone does not say.
    #[must_use]
    pub fn with_unread(mut self, unread: AttributesNotRead) -> Self {
        let AttributesNotRead {
            global,
            variables,
            names,
            extra,
        } = unread;
        self.unread = AttributesNotRead {
            global,
            variables: variables
                .into_iter()
                .map(|(name, reason)| (presented_name(&name).to_string(), reason))
                .collect(),
            names: names
                .into_iter()
                .map(|(name, lost)| (presented_name(&name).to_string(), lost))
                .collect(),
            extra: extra.map(|mut extra| {
                for v in &mut extra.undecodable {
                    v.name = presented_name(&v.name).to_string();
                }
                extra
            }),
        };
        self
    }

    /// The reader the values come from.
    pub fn reader(&self) -> &NetcdfReader<S> {
        self.reader.borrow()
    }

    /// The view the structure comes from, names as the file spells them.
    pub fn view(&self) -> &DatasetView {
        self.view.borrow()
    }
}

impl<S: ByteSource, R: Borrow<NetcdfReader<S>>, V: Borrow<DatasetView>> ArraySource
    for NetcdfArrays<R, V, S>
{
    fn group(&self) -> &Group {
        &self.group
    }

    /// Through an index of the variables, kept once a lookup has built it.
    fn array(&self, name: &str) -> Option<&fieldglass_core::ArrayDescription> {
        self.index.array(&self.group, name)
    }

    /// The view's `unsupported` list, in the shape every container states it
    /// (#709), with names spelled the way this seam spells a *readable* array's —
    /// `PRODUCT/sub` and not `/PRODUCT/sub`. Without that a host could not match
    /// a left-out name against the list it did get, which is the whole point of
    /// having one.
    fn left_out(&self) -> Vec<LeftOut> {
        self.view()
            .unsupported
            .iter()
            .map(|v| LeftOut {
                name: presented_name(&v.name).to_string(),
                reason: v.reason.clone(),
                cause: v.cause.clone(),
            })
            .collect()
    }

    /// [`AttributesNotRead::undecodable`](crate::AttributesNotRead::undecodable),
    /// as [`Self::open`] or [`Self::with_unread`] gave it, with names spelled
    /// as this seam spells them (#1855). Empty for [`Self::new`], since a
    /// view alone does not say.
    fn undecodable(&self) -> Vec<LeftOut> {
        self.unread
            .undecodable()
            .iter()
            .map(|v| LeftOut {
                name: v.name.clone(),
                reason: v.reason.clone(),
                cause: v.cause.clone(),
            })
            .collect()
    }

    /// The reason [`NetcdfReader::view_with_unread`] gave, under the name
    /// this presents the variable by.
    fn attributes_not_read(&self, array: &str) -> Option<String> {
        self.unread.variable(array).map(str::to_string)
    }

    /// The names [`NetcdfReader::view_with_unread`] gave beside that
    /// reason, under the same name.
    fn unread_attribute_names(&self, array: &str) -> Option<UnreadAttributeNames> {
        self.unread.variable_names(array).cloned()
    }

    fn global_attributes_not_read(&self) -> Option<String> {
        self.unread.global().map(str::to_owned)
    }

    /// What the reader read past in the HDF5 floating-point datatypes of the
    /// variables, their attributes and the groups' attributes (#2413), each
    /// a [`RULES`](crate::RULES) finding naming the variable or group and
    /// the attribute. A variable's is located at the variable, with
    /// `datatype` or `attribute "name"` as its object; a group's attribute
    /// is at no variable, with the group's HDF5 path, or the last 256 bytes
    /// of a longer one after `…`, and the attribute as its object
    /// (`/g attribute "units"`, #2476). What is read past: a bit
    /// offset and precision that run past the element, read
    /// through the sign, exponent and mantissa locations, and byte-order bit
    /// 6 set before datatype message version 3, ignored. At most
    /// [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE) of a rule,
    /// the last counting the rest. A classic file has none of these; a
    /// variable left out of the view is not read, and has none, nor do its
    /// attributes. Built when first asked, from the messages the listing
    /// read, and kept for the next call.
    ///
    /// Then, in a NetCDF-4 file, one finding for each group that tracks the
    /// creation order of its links when some link states none, which
    /// libhdf5 does not write: its links are read by name, and an axis of a
    /// dataset there with no dimension scale joins none of the group's
    /// dimensions (#2752). At no variable, with the group's HDF5 path, `/`
    /// or `/g`, as its object, or the last 256 bytes of a longer one after
    /// `…`.
    ///
    /// After them, in a classic or a NetCDF-4 file alike, one finding for
    /// each `_FillValue` or `missing_value` entry of an `_Unsigned` signed
    /// variable of up to 32 bits that is stated as an unsigned value past
    /// the signed range, such as 65535 on a `short`, and is read as the
    /// stored value it stands for, -1 (#2550), and for each such entry from
    /// 128 to 255 of a `byte` with no `_Unsigned` that is read as unsigned
    /// because its valid range is one of unsigned bytes, 255 being read as
    /// -1 (#2596). Located at the variable, with
    /// `attribute "_FillValue"` or `attribute "missing_value"` as its object.
    ///
    /// After those, the [`VALUE_OF_TYPE`](fieldglass_core::array::VALUE_OF_TYPE)
    /// findings of each variable in turn: first one for each `_FillValue`,
    /// `missing_value`, `valid_min`, `valid_max` or `valid_range` a numeric
    /// variable states as text, as
    /// [`CfUnpacking::stated_as_text_nug`](fieldglass_core::array::CfUnpacking::stated_as_text_nug)
    /// lists them (#2719): a repair when the rule uses a number the text
    /// holds, and ignored otherwise, when the finding says why. Each of
    /// these stated as several `NC_STRING`s is ignored too (#2783). After
    /// them, a [`PACKING_TYPE`](fieldglass_core::array::PACKING_TYPE)
    /// finding for a `scale_factor` and then an `add_offset` stated as text
    /// or as several `NC_STRING`s, when neither of the pair is used and the
    /// variable is not unpacked (#2783). An ignored
    /// `_FillValue`, of a type that has a default fill, names that default
    /// fill, which the decode masks in its place. Then one for each `_FillValue`, `missing_value`, `valid_min`,
    /// `valid_max` or `valid_range` entry that is no value of the variable's
    /// stored type once that repair is made, as
    /// [`CfUnpacking::out_of_type_nug`](fieldglass_core::array::CfUnpacking::out_of_type_nug)
    /// lists them (#2570): a bound so is not used, and a sentinel matches no
    /// stored value. A bound or a sentinel on a `float` that is read as the
    /// nearest `float`, such as a `double` 1e20, is a repair instead, whose
    /// `used` is that `float` (#2700). When the entry is not used and is the
    /// first `_FillValue` entry, the one the
    /// decode reads, of a type that has a default fill, the finding names
    /// that default fill, which is masked in its place, as its `used`: for
    /// a signed integer that states `_Unsigned = "true"`, as its stored type
    /// holds it (-32767 for a `short`, #2612). Located at the variable,
    /// with `attribute "valid_max"` and the rest as its object.
    ///
    /// Empty for a file with none of these.
    ///
    /// A call during which the source fails a read
    /// ([`Io`](FieldglassError::Io), [`ShortRead`](FieldglassError::ShortRead),
    /// [`NotFetched`](FieldglassError::NotFetched) or
    /// [`Canceled`](FieldglassError::Canceled)), or serves a short one (fewer
    /// bytes than were asked for), answers what it could still find, which
    /// may be nothing, and keeps none of it, so the next call reads again.
    fn findings(&self) -> Vec<fieldglass_core::Finding> {
        if let Some(kept) = self.findings.get() {
            return kept.clone();
        }
        let vars = &self.view().vars;
        let (mut findings, complete) = self.reader().float_findings(vars);
        // Read from the view, so they are complete whatever the source did.
        let unsigned = crate::rules::UnsignedSentinel::each(vars);
        findings.extend(fieldglass_core::listed(
            &unsigned,
            |_| {
                (
                    &fieldglass_core::array::UNSIGNED_SENTINEL,
                    fieldglass_core::ReaderAction::Repaired,
                )
            },
            crate::rules::UnsignedSentinel::finding,
        ));
        let out_of_type = crate::rules::OutOfType::each(vars);
        findings.extend(fieldglass_core::listed(
            &out_of_type,
            |entry| (entry.rule(), fieldglass_core::ReaderAction::Ignored),
            crate::rules::OutOfType::finding,
        ));
        if complete {
            // Another thread may have kept its own walk meanwhile.
            return self.findings.get_or_init(|| findings).clone();
        }
        findings
    }

    /// `true`: a netCDF attribute has a type of its own, so a variable's
    /// rule is
    /// [`CfUnpacking::from_nug_attributes`](crate::array::CfUnpacking::from_nug_attributes)
    /// (#2570).
    fn attributes_are_typed(&self) -> bool {
        true
    }

    /// The CF rule of the array's own attributes, as the default gives it,
    /// except that a 64-bit integer variable's `_FillValue` and
    /// `missing_value` are left out: [`read_region`](Self::read_region) has
    /// masked them already, compared as integers, and the rule's `f64`
    /// compare would also mask their neighbors (#2496). A variable that
    /// states `_Unsigned = "true"` is read as unsigned by the rule (#2550),
    /// and so is a `byte` whose valid range is one of unsigned bytes
    /// (#2570). On either, a `_FillValue` or `missing_value` entry stated
    /// past the signed range is in the rule as the stored value it stands
    /// for, such as -1 for 65535 on a `short` or 255 on a byte (#2550,
    /// #2596).
    fn unpacking(&self, array: &str, region: &[Range<u64>]) -> Option<crate::array::CfUnpacking> {
        let _ = region;
        self.array(array).map(crate::geometry::cf_rule)
    }

    /// Reads the region alone: the bytes of its runs in a classic file, the
    /// chunks it overlaps in a NetCDF-4 one (#939), as
    /// [`NetcdfReader::decode_region_raw`] reads them. The values are the raw
    /// decode's, fill and missing sentinels already masked, and, in a
    /// variable with no `_FillValue`, netCDF's default fill for its type
    /// as well, except for a one-byte type (#2496). An `_Unsigned`
    /// variable's is its stored type's, -32767 in a `short` (#2612). An
    /// `_Unsigned` variable's values are its signed
    /// codes here, and unsigned through
    /// [`read_region_physical`](ArraySource::read_region_physical), and so
    /// are those of a `byte` read as unsigned because its valid range is one
    /// of unsigned bytes (#2570). On either, each sentinel this masks is
    /// read as the stored value it stands for when it is stated past the
    /// signed range, so a `missing_value` of 255 on such a byte masks the
    /// stored -1 (#2596). On a `float`, each that is no `float` but rounds
    /// to one, such as a `double` 1e20, masks that nearest `float` (#2700).
    /// A sentinel stated as text is masked as the numbers it holds when the
    /// CF rule reads it so (#2719), and every entry of a `missing_value` is
    /// masked (#2782), as the physical read masks them.
    ///
    /// The region is checked against the shape [`Self::group`] gives the
    /// array. A NetCDF-4 unlimited dimension is as long as the longest
    /// variable on it, and a variable written for fewer records reads past
    /// them as its fill value, as netCDF-C reads it (#2433).
    fn read_region(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        // The first variable of the name, as a search of the view's in turn
        // finds it, through the index (#2504): `group` holds the view's
        // variables in the view's order, renamed as presented, so the array
        // the index finds sits where its variable does. A search in turn
        // made each read cost every variable, and a listing reads a
        // coordinate for each one it places.
        let found = self
            .index
            .array(&self.group, array)
            .and_then(|a| position_in(&self.group.arrays, a));
        let var = found
            .and_then(|at| self.view().vars.get(at))
            .ok_or_else(|| {
                // A variable the view left out is refused for that; any other
                // name is the caller's, not damage (#2697).
                self.left_out()
                    .into_iter()
                    .find(|l| l.name == array)
                    .map_or_else(
                        || FieldglassError::no_such_array(array),
                        |left_out| left_out.refusal(),
                    )
            })?;
        // An axis whose dimension is not listed has length 0, as everywhere
        // a shape is read off the group.
        let listed = || -> Vec<u64> {
            found
                .and_then(|at| self.group.arrays.get(at))
                .map(|a| {
                    a.dimensions
                        .iter()
                        .map(|name| {
                            self.group
                                .dimensions
                                .iter()
                                .find(|d| &d.name == name)
                                .map_or(0, |d| d.length)
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        self.reader()
            .decode_region_listed(var.decode_index, listed, region)
    }
}

/// The position in `arrays` of `found`, when it is one of them.
fn position_in(
    arrays: &[fieldglass_core::ArrayDescription],
    found: &fieldglass_core::ArrayDescription,
) -> Option<usize> {
    let size = std::mem::size_of::<fieldglass_core::ArrayDescription>().max(1);
    let at = std::ptr::from_ref(found)
        .addr()
        .checked_sub(arrays.as_ptr().addr())?
        / size;
    arrays
        .get(at)
        .filter(|a| std::ptr::eq(*a, found))
        .map(|_| at)
}
