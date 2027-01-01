//! HDF5 group + link-table traversal — enumerates a group's children (issue
//! #38, under #33). Given the root group's object header, follow its link
//! structures to list each child's name, object-header address, and kind.
//!
//! Two on-disk layouts are handled, matching the two bundled fixtures:
//!
//! * **Legacy symbol table** — a Symbol Table message (`0x0011`) points at a
//!   version-1 B-tree (`TREE`) of `SNOD` nodes plus a local heap (`HEAP`) that
//!   holds the link names.
//! * **Modern link info** — a Link Info message (`0x0002`) points at a fractal
//!   heap (`FRHP`) of link messages indexed by a version-2 B-tree (`BTHD`).
//!   Small groups instead store Link messages (`0x0006`) directly in the object
//!   header ("compact" storage); that case is handled too.
//!
//! [`list_root_children`] enumerates one group's immediate children;
//! [`list_all_children`] descends the whole tree, presenting objects in nested
//! groups with path-qualified names (#219). Decoding child *contents* is the
//! next layer (#39/#40). Layouts the fixtures don't exercise — multi-level
//! B-trees, indirect fractal-heap blocks, huge/tiny heap objects, I/O-filtered
//! heaps — return a clear error rather than risk a silent misread.
//!
//! Reference: HDF5 file format specification version 3, "Disk Format: Level 1"
//! <https://docs.hdfgroup.org/hdf5/develop/_f_m_t3.html>.

use super::heap::{self, FractalHeap};
use super::object_header::{self, read_uint_le};
use super::source::{
    ClaimedRanges, Cursor, Fields, FileCursor, check_btree_v1_level, scan_windows,
};
use super::{BtreeK, Hdf5Probe, Listing};
use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArrayError;
use fieldglass_core::bytes::{ByteSource, read_head};
use fieldglass_core::error::counted;
use std::collections::HashSet;

// Object-header message types consulted here.
const MSG_DATASPACE: u16 = 0x0001;
const MSG_LINK_INFO: u16 = 0x0002;
const MSG_DATATYPE: u16 = 0x0003;
const MSG_LINK: u16 = 0x0006;
const MSG_DATA_LAYOUT: u16 = 0x0008;
const MSG_SYMBOL_TABLE: u16 = 0x0011;

// On-disk structure signatures owned by this module.
const SIG_LOCAL_HEAP: &[u8; 4] = b"HEAP";
const SIG_BTREE_V1: &[u8; 4] = b"TREE";
const SIG_SNOD: &[u8; 4] = b"SNOD";

/// Link-name B-tree v2 record: `hash(4)` then the fractal-heap ID.
const LINK_RECORD_HEAP_ID_OFFSET: usize = 4;

/// What a second claim of a local heap means: two groups share one (ADR-0016
/// decision 2).
const LOCAL_HEAP: &str = "local heap";

/// Upper bound on the objects one listing holds: the members of one group, or
/// the datasets of the whole tree.
///
/// A policy cap, not a format limit: a valid file could hold more, so passing
/// it is [`ArrayError::ListingTooLarge`], which says the file is fine (#921),
/// rather than a parse error. A million objects is far past any real NetCDF-4
/// file.
const MAX_CHILDREN: usize = 1 << 20;
/// Upper bound on B-tree v1 nodes visited in one group — guards cyclic
/// sibling/child links. A limit of this reader, not of the format: a group
/// whose symbol table needs more nodes is valid (a small `K` makes many), so
/// passing it is a [`past_limit`](super::source::past_limit) refusal (#2489).
/// A version-1 node carries no checksum, so damage can lead the walk this far
/// too, and the refusal does not call the file fine.
const MAX_BTREE_NODES: usize = 4096;

/// Ceiling on the bytes of the path-qualified names one whole-file listing
/// gives its objects (#921).
///
/// Each object's name carries the path of every group above it, so objects
/// deep in a chain of nested groups share one long prefix and the listing
/// writes it out once per object: the names grow with objects times depth,
/// not with the file. 64 MiB is a million objects named with 64-byte paths,
/// far beyond any real NetCDF-4 file, and the same ceiling as the header memo.
/// A valid file can pass it, so passing it is
/// [`ArrayError::ListingTooLarge`], as for [`MAX_CHILDREN`].
const MAX_LISTED_NAME_BYTES: usize = 64 << 20;

/// The refusal for a listing past one of its caps: the file is fine, it holds
/// more than one listing keeps.
fn too_large(what: &'static str, limit: usize) -> FieldglassError {
    FieldglassError::Array(ArrayError::ListingTooLarge {
        what,
        limit: limit as u64,
    })
}

/// Ceiling on a link name read out of a local heap.
///
/// A heap name is null-terminated and its length is stated nowhere, so the
/// reader has to look for the terminator. Before the byte-access seam that
/// search ran to the end of the file image, which was free; through a
/// transport it would fetch the whole object to fail. netCDF caps a name at
/// `NC_MAX_NAME` (256 bytes) and HDF5 link names are of the same order, so this
/// is several hundred times any real name and still a bounded read. A longer
/// name is valid, so a name with no terminator in a window this long, where
/// the heap holds more, is a [`past_limit`](super::source::past_limit)
/// refusal (#2489); one with none before the heap's end is damage.
const MAX_LINK_NAME_BYTES: usize = 64 << 10;

/// What an object header turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildKind {
    /// A group — descend into it for more children.
    Group,
    /// A dataset — a NetCDF variable, or a pure dimension scale.
    Dataset,
    /// A named datatype. Not a variable, and not descended into.
    CommittedDatatype,
    /// An object whose header could not be read, so whether it is a dataset,
    /// a group or a named datatype is not known (#2403), or whose header was
    /// read and has none of the messages that make it one of the three
    /// (#2526). It is listed, left out with the reason
    /// [`Children::unreadable`] gives, and not descended into.
    Unreadable,
}

impl ChildKind {
    /// Whether an object of this kind takes a slot in the whole-file dataset
    /// list, the index space of every per-variable call: a dataset, and an
    /// object whose header could not be read, which may be one (#2403). The
    /// listing and every lookup by index count the same objects.
    pub(crate) fn takes_dataset_slot(self) -> bool {
        matches!(self, Self::Dataset | Self::Unreadable)
    }
}

/// Why an object could not be read (#2403): its header, or for a group its
/// links, and what kept it from being read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unreadable {
    /// The object-header address.
    address: u64,
    /// `true` for a group whose header was read and whose links could not
    /// be, `false` for an object whose header could not be read or is no
    /// group, dataset or named datatype.
    group: bool,
    /// What kept it from being read.
    why: Why,
}

/// What kept an object from being read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Why {
    /// It is damaged: a [`FieldglassError::Parse`], with its message.
    Damaged(String),
    /// It is in a version this build does not read: a
    /// [`FieldglassError::UnsupportedSection`], with its message.
    Newer(String),
    /// It is past one of this reader's limits on a size or count the file
    /// states: for a header, the bytes, chunks or messages this reader holds
    /// of one (#2489); for a group's links, a limit met reading them. Valid
    /// files can pass these (libhdf5 writes a version-1 header of compact
    /// attributes as large as they come), and so can damaged ones.
    TooLarge {
        /// What the limit counts, as the [`past_limit`](super::source::past_limit)
        /// refusal names it.
        what: &'static str,
        /// The limit.
        limit: u64,
    },
}

impl Why {
    /// Why a walk that failed with `e` could not read the object, or `e`
    /// itself when it is not the object's own, such as a failed read of the
    /// source.
    fn of(e: FieldglassError) -> Result<Self, FieldglassError> {
        match e {
            FieldglassError::Parse(m) => Ok(Self::Damaged(m)),
            FieldglassError::UnsupportedSection(m) => Ok(Self::Newer(m)),
            e if object_header::is_header_limit(&e) => Self::too_large(e),
            other => Err(other),
        }
    }

    /// Why a group whose links failed with `e` could not be read: as for a
    /// header, and past any of this reader's limits on a size or count the
    /// file states, met while the links are read (#2489).
    fn of_links(e: FieldglassError) -> Result<Self, FieldglassError> {
        match e {
            e if super::source::limit_of(&e).is_some() => Self::too_large(e),
            other => Self::of(other),
        }
    }

    /// [`Self::TooLarge`] for a [`past_limit`](super::source::past_limit)
    /// refusal `e`, or `e` itself for any other error.
    fn too_large(e: FieldglassError) -> Result<Self, FieldglassError> {
        match super::source::limit_of(&e) {
            Some((what, limit)) => Ok(Self::TooLarge { what, limit }),
            None => Err(e),
        }
    }
}

impl Unreadable {
    /// The object's header error, as the walk met it.
    pub(crate) fn error(&self) -> FieldglassError {
        match &self.why {
            Why::Damaged(m) => FieldglassError::Parse(m.clone()),
            Why::Newer(m) => FieldglassError::UnsupportedSection(m.clone()),
            Why::TooLarge { what, limit } => super::source::past_limit(what, *limit),
        }
    }

    /// What kept the object from being read.
    pub(crate) fn why(&self) -> &Why {
        &self.why
    }

    /// Whether this is a group whose links could not be read, rather than an
    /// object whose header could not be.
    pub(crate) fn is_group(&self) -> bool {
        self.group
    }
}

/// The objects a listing could not read, by object-header address.
pub(crate) type Unreadables = std::collections::BTreeMap<u64, Unreadable>;

/// A whole-file listing: every dataset, committed datatype and object whose
/// header could not be read, as [`list_all_children`] orders them, and why
/// each of the last could not be read. It derefs to the list.
#[derive(Debug, Clone, Default)]
pub(crate) struct Children {
    objects: Vec<GroupChild>,
    /// By object-header address, so a file of many links to damaged
    /// objects is looked up in log time. Empty, and unallocated, for a file
    /// whose headers all read.
    unreadable: Unreadables,
    /// The position in `objects` of each of [`Self::dataset_slots`], built
    /// on the first [`Self::dataset_slot`] of a listing of
    /// [`SLOTS_INDEXED_FROM`] objects or more (#2504). A boxed slice rather
    /// than a `Vec`, so the listing, held while the file is open, is no
    /// larger for `groups` (docs/performance.md).
    slots: std::sync::OnceLock<Box<[u32]>>,
    /// The nested groups, for the order netCDF-C visits them in (#2752).
    /// `None` for a file none of whose groups tracks creation order, and
    /// boxed, so it costs the listing one pointer.
    groups: Option<Box<GroupTable>>,
}

/// A listing's nested groups, each by its parent and its own link name, so
/// a group costs its name once and no copy of its path (#921): a path is
/// found by walking it from the root.
#[derive(Debug, Clone, Default)]
struct GroupTable {
    /// Each nested group, in the order the walk descends into them.
    groups: Vec<TableGroup>,
    /// The indexes of `groups`, by parent and then by name.
    by_name: Box<[u32]>,
    /// The groups, by index or [`ROOT_GROUP`], that track the creation
    /// order of their links when some link states none ([`UNORDERED`]).
    unordered: Vec<u32>,
}

/// One nested group of a [`GroupTable`].
#[derive(Debug, Clone)]
struct TableGroup {
    /// Its parent's index in the table, or [`ROOT_GROUP`].
    parent: u32,
    /// Its link's [`GroupChild::order`] in the parent.
    order: u32,
    /// Its link's name in the parent.
    name: Box<str>,
}

/// The root group's index in a [`GroupTable`], which lists only nested
/// groups.
const ROOT_GROUP: u32 = u32::MAX;

impl GroupTable {
    /// Fill [`Self::by_name`] once every group is in.
    fn index(&mut self) {
        let mut by_name: Vec<u32> = (0..self.groups.len() as u32).collect();
        by_name.sort_unstable_by_key(|&at| {
            let group = &self.groups[at as usize];
            (group.parent, &*group.name)
        });
        self.by_name = by_name.into_boxed_slice();
    }

    /// The group linked from `parent` as `name`.
    fn find(&self, parent: u32, name: &str) -> Option<u32> {
        let key = |&at: &u32| {
            let group = &self.groups[at as usize];
            (group.parent, &*group.name)
        };
        let at = self
            .by_name
            .binary_search_by(|at| key(at).cmp(&(parent, name)))
            .ok()?;
        Some(self.by_name[at])
    }

    /// The HDF5 path of the group at `at` as [`shown_path`] gives it,
    /// read from the names it keeps.
    fn shown_path(&self, at: u32) -> String {
        let groups = std::iter::successors(self.groups.get(at as usize), |g| {
            self.groups.get(g.parent as usize)
        });
        shown_path(groups.map(|g| &*g.name))
    }
}

/// The most bytes of a group's path that [`shown_path`] keeps.
const SHOWN_PATH_BYTES: usize = 256;

/// A group's HDF5 path as a finding shows it, from its names leaf first:
/// `/` for the root, `/G/H` below, or, past [`SHOWN_PATH_BYTES`], its last
/// bytes after `…`, cut on a character. A deep chain's paths grow with the
/// square of its depth across its groups, so a finding for each would not
/// be bounded otherwise (#921); this reads only the names it keeps.
pub(crate) fn shown_path<'a>(leaf_first: impl IntoIterator<Item = &'a str>) -> String {
    let mut names = Vec::new();
    let mut len = 0;
    let mut cut = false;
    for name in leaf_first {
        if len + 1 + name.len() > SHOWN_PATH_BYTES {
            let room = SHOWN_PATH_BYTES.saturating_sub(len + 1).min(name.len());
            let mut from = name.len() - room;
            while !name.is_char_boundary(from) {
                from += 1;
            }
            names.push(&name[from..]);
            cut = true;
            break;
        }
        names.push(name);
        len += 1 + name.len();
    }
    if names.is_empty() {
        return "/".to_string();
    }
    let mut path = String::with_capacity(len + 4);
    for (i, name) in names.iter().rev().enumerate() {
        if i == 0 && cut {
            path.push('…');
        } else {
            path.push('/');
        }
        path.push_str(name);
    }
    path
}

/// [`shown_path`] of a group's full HDF5 path, `/` or `/G/H`.
pub(crate) fn shown_path_of(path: &str) -> String {
    shown_path(path.rsplit('/').filter(|name| !name.is_empty()))
}

/// Two listings are equal when they list the same objects, whether or not
/// either has kept where its slots are.
impl PartialEq for Children {
    fn eq(&self, other: &Self) -> bool {
        self.objects == other.objects && self.unreadable == other.unreadable
    }
}

impl Eq for Children {}

/// The fewest objects a listing holds before [`Children::dataset_slot`]
/// keeps where each slot is rather than counting them each time: below it,
/// counting is as quick, and nothing is allocated.
const SLOTS_INDEXED_FROM: usize = 64;

impl Children {
    /// The [`GroupChild::order`] of the nested group at `path` (`/G/H`) in
    /// its parent group: [`BY_NAME`] for one visited by name, and for the
    /// root, which is in no group.
    pub(crate) fn group_order(&self, path: &str) -> u32 {
        let Some(table) = self.groups.as_deref() else {
            return BY_NAME;
        };
        let mut at = ROOT_GROUP;
        for name in path.trim_start_matches('/').split('/') {
            match table.find(at, name) {
                Some(group) => at = group,
                None => return BY_NAME,
            }
        }
        table.groups.get(at as usize).map_or(BY_NAME, |g| g.order)
    }

    /// Each group that tracks the creation order of its links when some
    /// link states none, in the order the walk meets them: its links are
    /// read by name ([`UNORDERED`]). By index, for
    /// [`Self::shown_group_path`], so no path is built for a group no
    /// finding names.
    pub(crate) fn unordered_groups(&self) -> &[u32] {
        self.groups
            .as_deref()
            .map_or(&[], |table| table.unordered.as_slice())
    }

    /// The HDF5 path of a group [`Self::unordered_groups`] gives, as a
    /// finding shows it: `/`, `/G/H`, or the last bytes of a long one
    /// after `…`, at most [`SHOWN_PATH_BYTES`] of them.
    pub(crate) fn shown_group_path(&self, group: u32) -> String {
        self.groups
            .as_deref()
            .map_or_else(|| "/".to_string(), |table| table.shown_path(group))
    }

    /// Why the header at `address`, an [`ChildKind::Unreadable`] object, could
    /// not be read.
    pub(crate) fn unreadable(&self, address: u64) -> Option<&Unreadable> {
        self.unreadable.get(&address)
    }

    /// The objects that take a slot in the whole-file dataset list
    /// ([`ChildKind::takes_dataset_slot`]), in order: the `n`-th is the one a
    /// variable with `decode_index` `n` names. Every lookup by that index
    /// walks this, so the listing and each lookup count the same objects
    /// (#2403, #2488).
    pub(crate) fn dataset_slots(&self) -> impl Iterator<Item = &GroupChild> + Clone {
        self.objects.iter().filter(|c| c.kind.takes_dataset_slot())
    }

    /// The `n`-th of [`Self::dataset_slots`], or `None` past the last.
    ///
    /// Counted afresh, every read of a variable cost every object of the
    /// file, and a listing reads a coordinate for each variable it places
    /// (#2504). So a large listing keeps where each slot is, taken from
    /// [`Self::dataset_slots`] itself so the two count the same objects.
    pub(crate) fn dataset_slot(&self, n: usize) -> Option<&GroupChild> {
        if self.objects.len() < SLOTS_INDEXED_FROM {
            return self.dataset_slots().nth(n);
        }
        let slots = self.slots.get_or_init(|| {
            let at = |c: &GroupChild| {
                let at = std::ptr::from_ref(c).addr() - self.objects.as_ptr().addr();
                u32::try_from(at / std::mem::size_of::<GroupChild>()).unwrap_or(u32::MAX)
            };
            self.dataset_slots().map(at).collect()
        });
        let at = usize::try_from(*slots.get(n)?).ok()?;
        self.objects.get(at)
    }
}

impl std::ops::Deref for Children {
    type Target = Vec<GroupChild>;

    fn deref(&self) -> &Vec<GroupChild> {
        &self.objects
    }
}

/// A child object of a group: its link name, the address of its object header,
/// and its classified kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GroupChild {
    /// The child's link name within its parent group.
    pub name: String,
    /// Byte offset of the child's object header, which is also the identity a
    /// `DIMENSION_LIST` reference resolves against.
    pub object_header_address: u64,
    /// What the object header turned out to be.
    pub kind: ChildKind,
    /// Where netCDF-C's `rec_read_metadata` visits the link among its
    /// group's others (#2752): its creation order when the group tracks
    /// that, or [`BY_NAME`] or [`UNORDERED`] when the group is visited by
    /// name. Within one group every link has the one kind.
    pub order: u32,
}

/// [`GroupChild::order`] in a group that does not track the creation order
/// of its links, which netCDF-C visits by name (`H5_INDEX_NAME`).
pub(crate) const BY_NAME: u32 = u32::MAX;

/// [`GroupChild::order`] in a group that tracks the creation order of its
/// links when one of them states none. netCDF-C visits the group in an
/// order this reader cannot rebuild, so it is read by name, and a dataset
/// there with no dimension scales joins none of the group's dimensions, as
/// the order would decide which (#2752).
pub(crate) const UNORDERED: u32 = u32::MAX - 1;

/// A link of a group as its link structures give it: its name, its target's
/// object-header address, and its creation order, or [`NO_ORDER`].
type Link = (String, u64, u32);

/// The creation order of a [`Link`] that states none.
const NO_ORDER: u32 = u32::MAX;

#[cfg(test)]
/// Enumerate the root group's immediate children, sorted by name.
pub(crate) fn list_root_children<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<Vec<GroupChild>, FieldglassError> {
    let root = super::root_group_address(source, probe)?;
    list_group_children(source, root, probe)
}

#[cfg(test)]
/// Enumerate one group's immediate children (by object-header address), sorted
/// by name. The building block for both the root listing and the recursive
/// descendant walk ([`list_all_children`]).
///
/// A symbol-table group reads its node limits from the superblock
/// ([`btree_k`](super::btree_k)), so `source` must hold one, even when the
/// probe was built by hand with [`Hdf5Probe::new`].
pub(crate) fn list_group_children<S: ByteSource + ?Sized>(
    source: &S,
    group_addr: u64,
    probe: &Hdf5Probe,
) -> Result<Vec<GroupChild>, FieldglassError> {
    group_children(
        source,
        group_addr,
        probe,
        &mut Listing::default(),
        &mut Unreadables::new(),
    )
}

/// [`list_group_children`] as one step of a whole-file listing: the group's
/// header, its link structures and each child's header are claimed in
/// `listing`, so a block another group or object already used is refused
/// (#921). A child whose header cannot be read is [`ChildKind::Unreadable`],
/// with why in `unreadable` (#2403).
///
/// The root may be any object, as in libhdf5: a dataset or a named datatype
/// there has no children. A root header with no Symbol Table, Link Info or
/// Datatype message is no object libhdf5 opens, and is refused, naming its
/// address (#2526).
fn group_children<S: ByteSource + ?Sized>(
    source: &S,
    group_addr: u64,
    probe: &Hdf5Probe,
    listing: &mut Listing,
    unreadable: &mut Unreadables,
) -> Result<Vec<GroupChild>, FieldglassError> {
    let osize = probe.offset_size;
    let lsize = probe.length_size;
    let header = listing.header(source, probe, group_addr)?;

    // A group uses exactly one of the two link layouts. Symbol Table wins if
    // present (legacy files); otherwise Link Info drives the modern path.
    // Whether the group tracks the creation order of its links, which a
    // symbol-table group never does.
    let mut tracked = false;
    let mut links: Vec<Link> = if let Some(msg) = header
        .messages
        .iter()
        .find(|m| m.msg_type == MSG_SYMBOL_TABLE)
    {
        symbol_table_links(
            source,
            &msg.body,
            (osize, lsize),
            super::btree_k(source, probe)?,
            &mut listing.file,
        )?
    } else if let Some(msg) = header.messages.iter().find(|m| m.msg_type == MSG_LINK_INFO) {
        let (links, tracks) = link_info_links(
            source,
            &header,
            &msg.body,
            (osize, lsize),
            &mut listing.file,
        )?;
        tracked = tracks;
        links
    } else {
        // Only the root reaches here: a nested group is walked only once
        // `kind_of` has found one of the two messages. libhdf5 opens any
        // object as the root, as `H5G_mkroot` does not ask its type, and
        // visits a dataset or named datatype there as an object with no
        // links. Both carry a Datatype message, which `H5O__dset_isa` and
        // `H5O__dtype_isa` ask for; a header with none is no object
        // `H5O__obj_class_real` knows, and libhdf5 refuses the root, so the
        // file is refused (#2526).
        if header.messages.iter().any(|m| m.msg_type == MSG_DATATYPE) {
            Vec::new()
        } else {
            return Err(no_object_kind(group_addr));
        }
    };

    links.sort_by(|a, b| a.0.cmp(&b.0));
    // netCDF-C visits a group that tracks creation order in that order
    // (`rec_read_metadata`, `H5_INDEX_CRT_ORDER`), and any other by name.
    let unordered = tracked && links.iter().any(|l| l.2 == NO_ORDER);
    links
        .into_iter()
        .map(|(name, addr, created)| {
            let kind = classify(source, addr, probe, listing, unreadable)?;
            let order = match (tracked, unordered) {
                (false, _) => BY_NAME,
                (true, true) => UNORDERED,
                (true, false) => created,
            };
            Ok(GroupChild {
                name,
                object_header_address: addr,
                kind,
                order,
            })
        })
        .collect()
}

#[cfg(test)]
/// Enumerate every dataset and committed datatype reachable from the root group,
/// descending into child groups, with **path-qualified** names. A root-group
/// child keeps its bare name (`temp`); a child of group `G` is named `/G/temp`,
/// and a grandchild `/G/H/temp` — the netCDF path convention (#219). Groups
/// themselves are not emitted (they are containers, not variables), but they are
/// recursed into.
///
/// Depth-first, pre-order, children name-sorted at every level, so the order is
/// deterministic and — for a file with no nested groups — identical to
/// [`list_root_children`]. That keeps the emitted order (and hence each
/// dataset's decode index) stable and shared between metadata resolution and the
/// decode path, which both walk this list.
///
/// A `visited` set of object-header addresses guards against a cyclic hard-link
/// graph, and a running count against a maliciously wide tree.
///
/// The traversal is an explicit frame stack, not native recursion: a
/// pathologically deep group chain (thousands of nested groups, each tiny on
/// disk) would otherwise overflow the call stack. Each frame holds one group's
/// name-sorted children, a cursor into them, and the length of that group's
/// path prefix in the one path the frames share; `visited` bounds the total
/// number of groups the stack can hold.
///
/// Every block the walk reads is claimed once across the whole file, so a
/// block that two groups or objects name is refused (#921), and the names it
/// gives are held to 64 MiB in all.
pub(crate) fn list_all_children<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<Vec<GroupChild>, FieldglassError> {
    all_children(source, probe).map(|c| c.objects.clone())
}

/// [`list_all_children`] without the copy, memoized on the probe (#414).
///
/// The walk is `O(datasets)` object headers and every metadata or decode call
/// starts from it, so it is done once per file. Callers inside the crate take
/// the shared `Arc`; the public function above hands out an owned clone to keep
/// its signature.
pub(crate) fn all_children<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<std::sync::Arc<Children>, FieldglassError> {
    probe.cache().children(source, || {
        walk_all_children(source, probe, Groups::None, MAX_LISTED_NAME_BYTES)
    })
}

/// Every group in the file, the root first as `/`, then each nested group by
/// its full path (`/PRODUCT`, `/PRODUCT/SUPPORT_DATA`), in the order
/// [`list_all_children`] descends them, with its object-header address
/// (#2059).
///
/// The same walk, with the same claims and caps, so a file the dataset
/// listing refuses is refused here too. A group reached by a second hard link
/// is listed once, under the path it was first reached by, as the walk
/// descends it once. Not memoized: the dataset listing is what every call
/// starts from, and a file's groups are asked for once by the listing, and
/// visited once by the findings ([`visit_groups`]), which `NetcdfArrays`
/// keeps (#2413).
///
/// Each group's path counts toward the listing's cap on name bytes, as a
/// dataset's does, since a chain of nested groups repeats every path above
/// it.
pub(crate) fn list_groups<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<Vec<(String, u64)>, FieldglassError> {
    list_groups_within(source, probe, MAX_LISTED_NAME_BYTES)
}

/// [`list_groups`] under a cap of `name_cap` name bytes, so a test can reach
/// the cap with a small file.
fn list_groups_within<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    name_cap: usize,
) -> Result<Vec<(String, u64)>, FieldglassError> {
    let root = super::root_group_address(source, probe)?;
    let mut groups = vec![("/".to_string(), root)];
    walk_all_children(source, probe, Groups::List(&mut groups), name_cap)?;
    Ok(groups)
}

/// Call `visit` with every group in the file as [`list_groups`] lists
/// them, the root first as `/`, each by its path and its object-header
/// address, without keeping the paths: the walk holds one, so a deep chain
/// of groups costs its path once rather than every path above each group
/// (#921, #2752).
pub(crate) fn visit_groups<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    mut visit: impl FnMut(&str, u64),
) -> Result<(), FieldglassError> {
    visit("/", super::root_group_address(source, probe)?);
    walk_all_children(
        source,
        probe,
        Groups::Visit(&mut visit),
        MAX_LISTED_NAME_BYTES,
    )?;
    Ok(())
}

/// What [`walk_all_children`] does with each nested group it descends.
enum Groups<'a> {
    /// Nothing.
    None,
    /// Adds its path and address, the path charged to the name cap.
    List(&'a mut Vec<(String, u64)>),
    /// Calls this with its path and address, which keeps nothing.
    Visit(&'a mut dyn FnMut(&str, u64)),
}

/// The walk behind [`all_children`] and, as `groups` says, behind
/// [`list_groups`], which it also fills with each nested group it
/// descends, and [`visit_groups`].
/// The path-qualified names it keeps come to at most `name_cap` bytes.
fn walk_all_children<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    mut groups: Groups<'_>,
    name_cap: usize,
) -> Result<Children, FieldglassError> {
    /// One group's in-progress traversal: its children, the next to visit, and
    /// how much of the shared path is this group's prefix (`""` for the root,
    /// `/G` for a nested group `G`).
    struct Frame {
        children: Vec<GroupChild>,
        next: usize,
        prefix_len: usize,
        /// The group's index in the [`GroupTable`].
        group: u32,
    }
    /// Whether a group's links, as listed, are [`UNORDERED`]: every link
    /// of a group has the one kind of order.
    fn unordered(children: &[GroupChild]) -> bool {
        children.first().is_some_and(|c| c.order == UNORDERED)
    }

    // Every block the walk reads is claimed once across all its groups and
    // objects (#921).
    let mut listing = Listing::default();
    let root = super::root_group_address(source, probe)?;
    let mut out = Vec::new();
    let mut unreadable = Unreadables::new();
    let mut visited = HashSet::new();
    visited.insert(root);
    let mut table = GroupTable::default();
    let root_children = group_children(source, root, probe, &mut listing, &mut unreadable)?;
    if unordered(&root_children) {
        table.unordered.push(ROOT_GROUP);
    }
    let mut stack = vec![Frame {
        children: root_children,
        next: 0,
        prefix_len: 0,
        group: ROOT_GROUP,
    }];
    // The path of the group being listed. Each frame holds only its length,
    // so a chain of nested groups costs its path once rather than a copy per
    // level, which grew with the square of the depth: 2,400 nested groups of
    // 200-character names peaked at 590 MB (#921).
    let mut path = String::new();
    let mut name_bytes = 0usize;

    while let Some(frame) = stack.last_mut() {
        let Some(child) = frame.children.get(frame.next).cloned() else {
            stack.pop();
            continue;
        };
        frame.next += 1;
        path.truncate(frame.prefix_len);
        let parent = frame.group;
        // The `frame` borrow ends here (below only touches `stack` as a whole).

        if out.len() >= MAX_CHILDREN {
            return Err(too_large("objects", MAX_CHILDREN));
        }
        // Root-group children keep their bare name (`temp`); a child of a nested
        // group is qualified by that group's leading-slash path (`/G/temp`).
        let mut child = child;
        if child.kind == ChildKind::Group {
            // A hard-link cycle (or a shared subgroup reached twice) would
            // otherwise loop forever / double-count; skip an already-seen
            // group object. Its path (e.g. `/G`) becomes the child prefix.
            if visited.insert(child.object_header_address) {
                match group_children(
                    source,
                    child.object_header_address,
                    probe,
                    &mut listing,
                    &mut unreadable,
                ) {
                    Ok(children) => {
                        path.push('/');
                        path.push_str(&child.name);
                        // The group's own name, not its path: a chain of
                        // groups costs each name once (#921).
                        name_bytes = name_bytes.saturating_add(child.name.len());
                        if name_bytes > name_cap {
                            return Err(too_large("bytes of path-qualified names", name_cap));
                        }
                        let group = u32::try_from(table.groups.len())
                            .ok()
                            .filter(|&at| at < ROOT_GROUP)
                            .ok_or_else(|| too_large("groups", ROOT_GROUP as usize))?;
                        table.groups.push(TableGroup {
                            parent,
                            order: child.order,
                            name: child.name.as_str().into(),
                        });
                        if unordered(&children) {
                            table.unordered.push(group);
                        }
                        match &mut groups {
                            Groups::None => {}
                            Groups::List(groups) => {
                                name_bytes = name_bytes.saturating_add(path.len());
                                if name_bytes > name_cap {
                                    return Err(too_large(
                                        "bytes of path-qualified names",
                                        name_cap,
                                    ));
                                }
                                groups.push((path.clone(), child.object_header_address));
                            }
                            Groups::Visit(visit) => visit(&path, child.object_header_address),
                        }
                        stack.push(Frame {
                            children,
                            next: 0,
                            prefix_len: path.len(),
                            group,
                        });
                        continue;
                    }
                    // A nested group whose links cannot be read is the one
                    // group's damage (#2403): it is listed as an object left
                    // out, and nothing in it is.
                    Err(e) if !listing.past_unread_header_cap() => {
                        let why = Why::of_links(e)?;
                        unreadable.insert(
                            child.object_header_address,
                            Unreadable {
                                address: child.object_header_address,
                                group: true,
                                why,
                            },
                        );
                        child.kind = ChildKind::Unreadable;
                    }
                    Err(e) => return Err(e),
                }
            } else if unreadable.contains_key(&child.object_header_address) {
                // A second link to a group left out is left out too.
                child.kind = ChildKind::Unreadable;
            }
        }
        match child.kind {
            ChildKind::Group => {}
            // An object whose header could not be read is listed by its
            // path, to be left out with why (#2403). If it is a group,
            // nothing in it is listed.
            ChildKind::Dataset | ChildKind::CommittedDatatype | ChildKind::Unreadable => {
                let name = if path.is_empty() {
                    child.name.clone()
                } else {
                    format!("{path}/{}", child.name)
                };
                name_bytes = name_bytes.saturating_add(name.len());
                if name_bytes > name_cap {
                    return Err(too_large("bytes of path-qualified names", name_cap));
                }
                out.push(GroupChild { name, ..child });
            }
        }
    }
    // A file none of whose groups is visited in creation order keeps no
    // table: every group is by name.
    let groups = (!table.unordered.is_empty() || table.groups.iter().any(|g| g.order != BY_NAME))
        .then(|| {
            table.index();
            Box::new(table)
        });
    Ok(Children {
        objects: out,
        unreadable,
        slots: std::sync::OnceLock::new(),
        groups,
    })
}

/// Classify a child by walking its object header and inspecting message types.
/// The header's chunks are claimed in `listing` on its first visit.
///
/// A header that does not parse, or that states a version this build does
/// not read, is the one object's (#2403): the child is
/// [`ChildKind::Unreadable`], why is added to `unreadable` once, and the walk
/// goes on, as libhdf5 opens every other object. That covers its prefix,
/// checksum, message framing and continuations, and a chunk that lies in a
/// block the listing has read already, which libhdf5 refuses in the second
/// header to name it too. A header that states more bytes than this reader
/// holds of one is left out too, as one it does not read. A header that
/// reads and has none of the messages that make a group, a dataset or a
/// named datatype is left out as damaged, as libhdf5 refuses to open it
/// (#2526). A failed read of the source, or a listing past its
/// caps, still fails the walk, and so do headers that fail once what they
/// have read passes the listing's bound on it.
fn classify<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    probe: &Hdf5Probe,
    listing: &mut Listing,
    unreadable: &mut Unreadables,
) -> Result<ChildKind, FieldglassError> {
    // A header that states more than this reader holds of one header is
    // refused before it is read. That is this build's limit, not damage:
    // libhdf5 writes a version-1 header of compact attributes as large as
    // they come. So the one object is left out as not read, and the rest of
    // the file is listed, rather than the file being refused as too large.
    let why = match listing.header(source, probe, addr) {
        Ok(header) => match kind_of(&header) {
            Some(kind) => return Ok(kind),
            // Read, but none of the three: damage, as libhdf5 refuses to
            // open it (#2526).
            None => Why::of(no_object_kind(addr))?,
        },
        Err(e) => Why::of(e)?,
    };
    // Headers that fail are left out, up to a bound on what they read.
    if listing.past_unread_header_cap() {
        return Err(listing.unread_headers_past_cap());
    }
    // A second link to the object meets the same error, and says so once.
    unreadable.entry(addr).or_insert(Unreadable {
        address: addr,
        group: false,
        why,
    });
    Ok(ChildKind::Unreadable)
}

/// What a header that was read is, from its message types, or `None` when it
/// has none of the messages that make a group, a dataset or a named
/// datatype.
fn kind_of(header: &object_header::ObjectHeader) -> Option<ChildKind> {
    let has = |t: u16| header.messages.iter().any(|m| m.msg_type == t);
    // Groups carry link structures; datasets carry a dataspace and a data
    // layout; a committed datatype is a bare datatype with neither. A header
    // with a layout and no dataspace is a damaged dataset, left out when it
    // is described, not a named datatype passed over unlisted (#2403):
    // libhdf5 opens it as a dataset and refuses the read.
    if has(MSG_SYMBOL_TABLE) || has(MSG_LINK_INFO) {
        Some(ChildKind::Group)
    } else if has(MSG_DATASPACE) || has(MSG_DATA_LAYOUT) {
        Some(ChildKind::Dataset)
    } else if has(MSG_DATATYPE) {
        Some(ChildKind::CommittedDatatype)
    } else {
        // libhdf5 decides a group by these two messages alone
        // (`H5O__group_isa`), and refuses a header that is no group, dataset
        // or named datatype as "unable to determine object type"
        // (`H5O__obj_class_real`). HDF5 File Format Specification IV.A.2:
        // a group's links are in a Link Info or a Symbol Table message.
        None
    }
}

/// The refusal of the object header at `addr`, which has no Symbol Table,
/// Link Info or Datatype message, so none of the messages libhdf5 asks of a
/// group, a dataset or a named datatype.
fn no_object_kind(addr: u64) -> FieldglassError {
    FieldglassError::Parse(format!(
        "the HDF5 object header at address {addr} has no Symbol Table, Link Info or \
         Datatype message, so it is not a group, a dataset or a named datatype"
    ))
}

// ---------------------------------------------------------------------------
// Legacy symbol-table path
// ---------------------------------------------------------------------------

/// Resolve links from a Symbol Table message body: B-tree v1 address + local
/// heap address.
fn symbol_table_links<S: ByteSource + ?Sized>(
    source: &S,
    body: &[u8],
    (osize, lsize): (u8, u8),
    k: BtreeK,
    file: &mut ClaimedRanges,
) -> Result<Vec<Link>, FieldglassError> {
    let o = osize as usize;
    if body.len() < 2 * o {
        return Err(FieldglassError::Parse(
            "symbol table message too small".into(),
        ));
    }
    let btree_addr = read_uint_le(body, 0, o)?;
    let heap_addr = read_uint_le(body, o, o)?;
    let heap_data = local_heap_data_segment(source, heap_addr, (osize, lsize), file)?;

    // Every B-tree node and SNOD is claimed by its range of the file, and
    // every name by its range of the heap, so none is read twice (#901): one
    // SNOD named 8,192 times, its entries all naming one 60 KB name, made a
    // 197 KB file use 3.85 GB. A valid group gives each its own storage.
    // `file` is the file ranges the whole listing has read, so two groups
    // sharing a node or a heap are refused too (#921); the names are offsets
    // in this group's heap, which no other group may use.
    let mut names = ClaimedRanges::default();
    let mut snods = Vec::new();
    collect_snods(
        source,
        btree_addr,
        (osize, lsize),
        k.group_node_max(),
        &mut snods,
        file,
    )?;

    let mut links = Vec::new();
    for snod in snods {
        read_snod(
            source,
            snod,
            heap_data,
            (osize, lsize),
            k.symbol_node_max(),
            &mut links,
            (&mut *file, &mut names),
        )?;
    }
    Ok(links)
}

/// A local heap's data segment: where it is in the file and how long it is.
/// A name is an offset into it, and lies inside it (#908).
#[derive(Debug, Clone, Copy)]
struct HeapSegment {
    address: u64,
    size: u64,
}

/// A symbol-table entry's cache type for a symbolic (soft) link.
const SYMBOL_TABLE_SOFT_LINK: u64 = 2;

/// Read a local heap's header and return its data segment.
///
/// The header and the data segment are claimed in `file`, the file ranges the
/// listing has read: each group has a local heap of its own, and groups that
/// shared one read every name in it once per group (#921).
fn local_heap_data_segment<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    (osize, lsize): (u8, u8),
    file: &mut ClaimedRanges,
) -> Result<HeapSegment, FieldglassError> {
    let mut cur = FileCursor::at(source, addr)?;
    cur.tag(SIG_LOCAL_HEAP)?;
    // HDF5 file format specification 3.0, III.D "Local Heaps": only version 0
    // is defined.
    cur.version("local heap", 0, 0)?;
    cur.skip(3)?; // reserved
    let size = cur.uint(lsize as usize)?; // data segment size
    cur.uint(lsize as usize)?; // free-list head offset
    let address = cur.uint(osize as usize)?; // address of data segment
    file.claim_store(addr, cur.position() - addr, "local heap", LOCAL_HEAP)?;
    file.claim_store(address, size, "local heap data segment", LOCAL_HEAP)?;
    Ok(HeapSegment { address, size })
}

/// Walk a version-1 B-tree group node, collecting the addresses of its leaf
/// `SNOD` nodes. Traversal is iterative with an explicit work-list (not native
/// recursion) and bounded by [`MAX_BTREE_NODES`], so a malformed or cyclic tree
/// terminates with an error rather than overflowing the stack. A node holding
/// more than `max_entries` (2K, Group Internal Node K) is refused (#920), and
/// so is a child that is not one level below its parent, as
/// [`check_btree_v1_level`] holds it (#2126).
fn collect_snods<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    (osize, lsize): (u8, u8),
    max_entries: usize,
    out: &mut Vec<u64>,
    nodes: &mut ClaimedRanges,
) -> Result<(), FieldglassError> {
    let o = osize as usize;
    let l = lsize as usize;
    // Each node to visit, with the level its parent expects it at. The root
    // may sit at any level.
    let mut pending: Vec<(u64, Option<u8>)> = vec![(addr, None)];
    let mut visited = 0usize;
    while let Some((node_addr, expected)) = pending.pop() {
        visited += 1;
        if visited > MAX_BTREE_NODES {
            return Err(super::source::past_limit(
                "B-tree nodes in one HDF5 group's symbol table",
                MAX_BTREE_NODES as u64,
            ));
        }
        let mut cur = FileCursor::at(source, node_addr)?;
        cur.tag(SIG_BTREE_V1)?;
        let node_type = cur.byte()?;
        if node_type != 0 {
            return Err(FieldglassError::Parse(format!(
                "expected B-tree v1 group node, got node type {node_type}"
            )));
        }
        let level = cur.byte()?;
        check_btree_v1_level("group B-tree", level, expected)?;
        let entries = cur.u16()? as usize;
        if entries > max_entries {
            return Err(FieldglassError::Parse(format!(
                "group B-tree node holds {entries} entries, more than 2K = {max_entries}"
            )));
        }
        // The node's bytes: signature, type, level and count (8), two sibling
        // addresses, then `entries` key/child pairs and a closing key. A key
        // is a local-heap offset, Size of Lengths wide (specification,
        // "Version 1 B-trees"; libhdf5 `H5G_node_decode_key`), and a child an
        // address (#922).
        let node_len = (8 + 2 * o + entries * (l + o) + l) as u64;
        nodes.claim(node_addr, node_len, "group B-tree node")?;
        cur.skip(2 * o)?; // left + right sibling addresses
        // Keys and child pointers interleave: key, child, key, child, …, key. We
        // only need the child pointers; leaves hold SNOD addresses, internal
        // nodes hold child B-tree nodes.
        for _ in 0..entries {
            cur.uint(l)?; // key (byte offset into the local heap)
            let child = cur.uint(o)?;
            if level == 0 {
                if out.len() >= MAX_CHILDREN {
                    return Err(too_large("symbol-table nodes in one group", MAX_CHILDREN));
                }
                out.push(child);
            } else {
                pending.push((child, Some(level - 1)));
            }
        }
    }
    Ok(())
}

/// Read a symbol-table node's entries, resolving names from the heap data
/// segment.
///
/// `claims` are the group's node ranges in the file and name ranges in the
/// heap; this SNOD and each name it reads are claimed in them (#901). A node
/// holding more than `max_entries` (2K, Group Leaf Node K) is refused (#920).
fn read_snod<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    heap_data: HeapSegment,
    (osize, lsize): (u8, u8),
    max_entries: usize,
    out: &mut Vec<Link>,
    (nodes, names): (&mut ClaimedRanges, &mut ClaimedRanges),
) -> Result<(), FieldglassError> {
    let o = osize as usize;
    let l = lsize as usize;
    let mut cur = FileCursor::at(source, addr)?;
    cur.tag(SIG_SNOD)?;
    // HDF5 file format specification 3.0, III.B "Group Symbol Table Nodes":
    // version 1 is the only one, and "there is no version '0'".
    cur.version("symbol table node", 1, 1)?;
    cur.skip(1)?; // reserved
    let count = cur.u16()? as usize;
    if count > max_entries {
        return Err(FieldglassError::Parse(format!(
            "symbol-table node holds {count} entries, more than 2K = {max_entries}"
        )));
    }
    // Signature, version, reserved and count (8), then `count` entries of a
    // name offset, a header address, cache type, reserved and scratch-pad.
    // The name offset is Size of Lengths wide, as libhdf5 reads and writes it
    // (`H5G_ent_decode`), like every other local-heap offset; the
    // specification's "Symbol Table Entry" table marks it Size of Offsets.
    // The two agree unless the sizes differ, and libhdf5 writes these files
    // (#922).
    nodes.claim(addr, (8 + count * (l + o + 24)) as u64, "symbol-table node")?;
    for _ in 0..count {
        let name_offset = cur.uint(l)?;
        let oh_addr = cur.uint(o)?;
        let cache_type = cur.uint(4)?;
        cur.skip(4 + 16)?; // reserved + scratch-pad
        // Cache type 2 is a symbolic link (HDF5 File Format Specification,
        // "Symbol Table Entry"): its header address is undefined and the
        // scratch-pad holds its target's offset in the heap. Hard links are
        // what a listing names, as `parse_link_message` skips a soft one in
        // the newer link messages, so it is skipped unread (#914). Reading an
        // object header at its undefined address failed the whole group.
        if cache_type == SYMBOL_TABLE_SOFT_LINK {
            continue;
        }
        // Its first byte before it is read, so a repeated offset is refused
        // without reading the name again; then the rest and its terminator.
        names.claim(name_offset, 1, "group member name")?;
        let name = read_heap_name(source, heap_data, name_offset)?;
        if !name.is_empty() {
            names.claim(name_offset + 1, name.len() as u64, "group member name")?;
        }
        push_link(out, (name, oh_addr, NO_ORDER))?;
    }
    Ok(())
}

/// Read a null-terminated link name from the local heap data segment.
///
/// The name's length is not stated anywhere, so this reads a window and looks
/// for the terminator in it, widening the window only when it is not there.
/// Two bounds, for two different hazards. [`MAX_LINK_NAME_BYTES`] stops a name
/// with no terminator from being scanned to the end of the file, which over a
/// transport would fetch the whole object to fail. Starting small stops the
/// *ordinary* case — a group with many links, each named a dozen bytes — from
/// fetching the ceiling once per link, which is the fixed-large-window mistake
/// [`source`](super::source) exists to avoid.
fn read_heap_name<S: ByteSource + ?Sized>(
    source: &S,
    heap: HeapSegment,
    offset: u64,
) -> Result<String, FieldglassError> {
    // The name lies inside the heap's data segment (HDF5 File Format
    // Specification, "Local Heap"; #908). An offset at or past its end names
    // nothing, and the scan reads no further than the end. libhdf5 refuses the
    // first ("unable to offset into local heap data block") but accepts a name
    // whose terminator falls past the end; the spec puts the whole string in
    // the segment, so that is refused here too, a known divergence.
    if offset >= heap.size {
        return Err(FieldglassError::Parse(format!(
            "heap name offset {offset} is past the local heap's {}-byte data segment",
            heap.size
        )));
    }
    let start = heap::checked_add(heap.address, offset)?;
    let room = usize::try_from(heap.size - offset).unwrap_or(usize::MAX);
    let ceiling = MAX_LINK_NAME_BYTES.min(room);
    let mut ended = false;
    for want in scan_windows(ceiling) {
        // `read_head`: a source error is the error, and a window served short
        // is `ShortRead`. Only a window clamped by the file's size comes back
        // under `want`, which is what the break below keys on (#998 pattern).
        let window = read_head(source, start, want)?;
        if let Some(end) = window.iter().position(|&b| b == 0) {
            return decode_name(&window[..end]);
        }
        // No terminator, and the file had no more to give (`want` was clamped
        // by its size): the name runs off the end rather than being longer than
        // the window.
        if window.len() < want {
            ended = true;
            break;
        }
    }
    if room <= MAX_LINK_NAME_BYTES {
        return Err(FieldglassError::Parse(
            "heap name runs past the end of its local heap's data segment".into(),
        ));
    }
    // Damage, not a long name: the file ends before the name does (#2489).
    if ended {
        return Err(FieldglassError::Parse(
            "heap name runs past the end of the file".into(),
        ));
    }
    Err(super::source::past_limit(
        "bytes in one HDF5 link name",
        MAX_LINK_NAME_BYTES as u64,
    ))
}

// ---------------------------------------------------------------------------
// Modern link-info path
// ---------------------------------------------------------------------------

/// Resolve links from a Link Info message: either compact Link messages in the
/// header, or a fractal heap indexed by a version-2 B-tree. With them,
/// whether the group tracks their creation order, which every link message
/// then states, in either storage.
fn link_info_links<S: ByteSource + ?Sized>(
    source: &S,
    header: &object_header::ObjectHeader,
    body: &[u8],
    (osize, lsize): (u8, u8),
    file: &mut ClaimedRanges,
) -> Result<(Vec<Link>, bool), FieldglassError> {
    let o = osize as usize;
    // version (1) + flags (1), then an optional maximum creation index, a
    // fixed 8 bytes (specification, "Link Info Message"; libhdf5 reads it with
    // `INT64DECODE`), not Size of Lengths (#922).
    if body.len() < 2 {
        return Err(FieldglassError::Parse("link info message too small".into()));
    }
    // HDF5 file format specification 3.0, IV.A.2.c "The Link Info Message":
    // only version 0 is defined.
    super::check_version("link info message", body[0], 0, 0)?;
    let flags = body[1];
    let mut pos = 2usize;
    // Bit 0: creation order is tracked, and the maximum index is stated.
    let tracked = flags & 0x01 != 0;
    if tracked {
        pos += 8; // maximum creation index
    }
    let heap_addr = read_uint_le(body, pos, o)?;

    // Undefined fractal-heap address ⇒ links are stored compactly in the header.
    if object_header::is_undefined_address(heap_addr, osize) {
        let mut links = Vec::new();
        for msg in header.messages.iter().filter(|m| m.msg_type == MSG_LINK) {
            if let Some(link) = parse_link_message(&msg.body, osize)? {
                push_link(&mut links, link)?;
            }
        }
        return Ok((links, tracked));
    }

    let btree_addr = read_uint_le(body, pos + o, o)?;
    // The heap, the B-tree and any huge link are claimed in `file`, so groups
    // sharing one dense link store are refused rather than each listing all
    // of it (#921).
    let mut heap = FractalHeap::parse(source, heap_addr, osize, lsize, file)?;
    // The format fixes a link record's layout: a 4-byte name hash or 8-byte
    // creation order, then the 7-byte fractal-heap ID (#895).
    let layout = |t: u8, size: usize| match (t, size) {
        (5, 11) | (6, 15) => Ok(()),
        (5 | 6, _) => Err(FieldglassError::Parse(format!(
            "B-tree v2 type {t} link records are {counted_a}; the format fixes {}",
            if t == 5 { 11 } else { 15 },
            counted_a = counted(size, "byte")
        ))),
        _ => Err(FieldglassError::Parse(format!(
            "B-tree v2 type {t} is not one the format uses for links (5 or 6)"
        ))),
    };
    let (btree_type, records) = heap::btree_v2_records_in(
        source,
        btree_addr,
        (osize, lsize),
        heap::BTreeRole::Links,
        &layout,
        file,
    )?;
    if btree_type != 5 && btree_type != 6 {
        return Err(FieldglassError::Parse(format!(
            "B-tree v2 type {btree_type} is not one the format uses for links (5 or 6)"
        )));
    }

    let mut links = Vec::new();
    // One per listing, so no heap object is read twice (#899 review).
    let mut reads = heap::HeapReads::new(file);
    for record in records {
        let id = record
            .get(LINK_RECORD_HEAP_ID_OFFSET..LINK_RECORD_HEAP_ID_OFFSET + heap.heap_id_len)
            .ok_or_else(|| FieldglassError::Parse("link record too small for a heap ID".into()))?;
        // A link past the heap-object cap is skipped, so the group keeps its
        // other members (#997), as it skips a soft or external link.
        let Some(object) = heap.object_within_cap(source, id, &mut reads)? else {
            continue;
        };
        if let Some(link) = parse_link_message(&object, osize)? {
            push_link(&mut links, link)?;
        }
    }
    Ok((links, tracked))
}

/// Parse a Link message body, returning `(name, object_header_address,
/// creation order)` for hard links, the order [`NO_ORDER`] when the message
/// states none. Soft/external links (which target a path, not an object
/// header) are skipped by returning `None`.
fn parse_link_message(body: &[u8], osize: u8) -> Result<Option<Link>, FieldglassError> {
    let mut cur = Cursor::over(body);
    // HDF5 file format specification 3.0, IV.A.2.g "The Link Message": only
    // version 1 is defined.
    cur.version("link message", 1, 1)?;
    let flags = cur.byte()?;
    let link_type = if flags & 0x08 != 0 { cur.byte()? } else { 0 };
    // The creation order, an index libhdf5 counts up from 0 in the group.
    // One past what a `u32` holds below the two markers sorts with the
    // largest, by name, which no file libhdf5 writes reaches.
    let created = if flags & 0x04 != 0 {
        let raw = cur.uint(8)?;
        u32::try_from(raw).map_or(UNORDERED - 1, |c| c.min(UNORDERED - 1))
    } else {
        NO_ORDER
    };
    if flags & 0x10 != 0 {
        cur.skip(1)?; // link name character set
    }
    let name_len_width = 1usize << (flags & 0x03);
    let name_len = cur.usize(name_len_width)?;
    let name = decode_name(cur.take(name_len)?)?;
    if link_type != 0 {
        return Ok(None); // not a hard link → no object-header target
    }
    let addr = cur.uint(osize as usize)?;
    Ok(Some((name, addr, created)))
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn push_link(out: &mut Vec<Link>, link: Link) -> Result<(), FieldglassError> {
    if out.len() >= MAX_CHILDREN {
        return Err(too_large("links in one group", MAX_CHILDREN));
    }
    out.push(link);
    Ok(())
}

fn decode_name(raw: &[u8]) -> Result<String, FieldglassError> {
    String::from_utf8(raw.to_vec())
        .map_err(|_| FieldglassError::Parse("link name is not valid UTF-8".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `n`-th dataset slot is the one counting [`Children::dataset_slots`]
    /// finds, below the size at which the slots are kept and above it, with
    /// groups and named datatypes, which take no slot, between them (#2504).
    #[test]
    fn a_kept_slot_is_the_slot_a_count_finds() {
        let kinds = [
            ChildKind::Dataset,
            ChildKind::Group,
            ChildKind::Unreadable,
            ChildKind::CommittedDatatype,
            ChildKind::Dataset,
        ];
        for len in [SLOTS_INDEXED_FROM - 1, SLOTS_INDEXED_FROM, 300] {
            let children = Children {
                objects: (0..len)
                    .map(|i| GroupChild {
                        name: format!("c{i}"),
                        object_header_address: i as u64,
                        kind: kinds[i % kinds.len()],
                        order: BY_NAME,
                    })
                    .collect(),
                ..Children::default()
            };
            let slots = children.dataset_slots().count();
            assert!(slots < len, "{len}");
            for n in 0..=slots {
                assert_eq!(
                    children.dataset_slot(n),
                    children.dataset_slots().nth(n),
                    "slot {n} of {len}"
                );
            }
            assert_eq!(
                children.slots.get().is_some(),
                len >= SLOTS_INDEXED_FROM,
                "{len}"
            );
        }
    }

    /// A group's path counts toward the cap on name bytes when groups are
    /// listed (#2059). The 600 nested groups of 200-character names in
    /// `hdf5_deep_group_chain.h5` repeat each path above them, about 36 MB of
    /// paths, while the one dataset's name is 120 KB: under a 1 MiB cap the
    /// datasets list and the groups are refused.
    #[test]
    fn a_groups_path_counts_toward_the_name_cap() {
        let file = include_bytes!("../../tests/fixtures/hdf5_deep_group_chain.h5").as_slice();
        let probe = crate::hdf5::probe(file).unwrap();
        let cap = 1 << 20;
        let datasets =
            walk_all_children(file, &probe, Groups::None, cap).expect("the dataset fits");
        assert_eq!(datasets.len(), 1);
        assert!(datasets[0].name.len() > 100_000);
        match list_groups_within(file, &probe, cap) {
            Err(FieldglassError::Array(ArrayError::ListingTooLarge { .. })) => {}
            other => panic!("{:?}", other.map(|g| g.len())),
        }
        let groups = list_groups_within(file, &probe, MAX_LISTED_NAME_BYTES).unwrap();
        assert_eq!(groups.len(), 601);
    }

    /// Overwrite `buf` at `at` with `data`, growing the buffer as needed.
    fn put(buf: &mut Vec<u8>, at: usize, data: &[u8]) {
        if buf.len() < at + data.len() {
            buf.resize(at + data.len(), 0);
        }
        buf[at..at + data.len()].copy_from_slice(data);
    }

    #[test]
    fn parses_hard_link_message() {
        // version(1) flags(0 → 1-byte name length) name_len(1)=4 name addr(8).
        let mut body = vec![1u8, 0x00, 4];
        body.extend_from_slice(b"node");
        body.extend_from_slice(&0x1234u64.to_le_bytes());
        let link = parse_link_message(&body, 8).unwrap().unwrap();
        assert_eq!(link, ("node".to_string(), 0x1234, NO_ORDER));
    }

    /// A link's creation order is read when its flags say it is there, and
    /// one past what the markers leave is held below them (#2752).
    #[test]
    fn reads_a_link_s_creation_order() {
        let link = |order: u64| {
            // flags: creation order present, 1-byte name length.
            let mut body = vec![1u8, 0x04];
            body.extend_from_slice(&order.to_le_bytes());
            body.push(1);
            body.extend_from_slice(b"n");
            body.extend_from_slice(&0x40u64.to_le_bytes());
            parse_link_message(&body, 8).unwrap().unwrap()
        };
        assert_eq!(link(3), ("n".to_string(), 0x40, 3));
        assert_eq!(link(u64::MAX).2, UNORDERED - 1);
        assert_eq!(link(u64::from(UNORDERED)).2, UNORDERED - 1);
    }

    /// A group's order is found by its path, each name in its own parent:
    /// `/a/k` and `/b/k` are two groups (#2752).
    #[test]
    fn a_group_s_order_is_found_by_its_path() {
        let group = |parent, order, name: &str| TableGroup {
            parent,
            order,
            name: name.into(),
        };
        let mut table = GroupTable {
            groups: vec![
                group(ROOT_GROUP, 1, "b"),
                group(0, 7, "k"),
                group(ROOT_GROUP, 0, "a"),
                group(2, 3, "k"),
                group(ROOT_GROUP, 2, "k"),
            ],
            unordered: vec![3, ROOT_GROUP],
            ..GroupTable::default()
        };
        table.index();
        let children = Children {
            groups: Some(Box::new(table)),
            ..Children::default()
        };
        for (path, order) in [
            ("/a", 0),
            ("/b", 1),
            ("/k", 2),
            ("/a/k", 3),
            ("/b/k", 7),
            ("/c", BY_NAME),
            ("/a/k/x", BY_NAME),
            ("", BY_NAME),
        ] {
            assert_eq!(children.group_order(path), order, "{path}");
        }
        let shown: Vec<_> = children
            .unordered_groups()
            .iter()
            .map(|&at| children.shown_group_path(at))
            .collect();
        assert_eq!(shown, ["/a/k", "/"]);
        assert_eq!(Children::default().group_order("/a"), BY_NAME);
    }

    /// A long path is shown by its last bytes, cut on a character, after
    /// `…`; a short one whole.
    #[test]
    fn a_long_group_path_is_shown_by_its_end() {
        let mut groups = Vec::new();
        for i in 0..40u32 {
            groups.push(TableGroup {
                parent: if i == 0 { ROOT_GROUP } else { i - 1 },
                order: i,
                name: format!("é{i:02}ggg").into(),
            });
        }
        let table = GroupTable {
            groups,
            ..GroupTable::default()
        };
        let shown = table.shown_path(39);
        assert!(shown.starts_with('…'), "{shown}");
        assert!(shown.ends_with("/é37ggg/é38ggg/é39ggg"), "{shown}");
        assert!(
            shown.len() <= SHOWN_PATH_BYTES + '…'.len_utf8(),
            "{}",
            shown.len()
        );
        assert_eq!(table.shown_path(1), "/é00ggg/é01ggg");
        let one = GroupTable {
            groups: vec![TableGroup {
                parent: ROOT_GROUP,
                order: 0,
                name: "é".repeat(300).into(),
            }],
            ..GroupTable::default()
        };
        let shown = one.shown_path(0);
        assert_eq!(shown, format!("…{}", "é".repeat(SHOWN_PATH_BYTES / 2 - 1)));
        // A path given whole is shown as the table shows it.
        let whole: String = (0..40).map(|i| format!("/é{i:02}ggg")).collect();
        assert_eq!(shown_path_of(&whole), table.shown_path(39));
        assert_eq!(shown_path_of("/é00ggg/é01ggg"), "/é00ggg/é01ggg");
        assert_eq!(shown_path_of("/"), "/");
    }

    #[test]
    fn skips_soft_link_message() {
        // flags bit3 set ⇒ explicit link type; type 1 (soft) is not a hard link.
        let mut body = vec![1u8, 0x08, 1, 4];
        body.extend_from_slice(b"soft");
        assert!(parse_link_message(&body, 8).unwrap().is_none());
    }

    #[test]
    fn walks_symbol_table_group() {
        let mut buf = vec![0u8; 0x500];
        // Heap data segment with two null-terminated names.
        put(&mut buf, 0x200, b"alpha\0");
        put(&mut buf, 0x206, b"beta\0");
        // Local heap header pointing at the data segment.
        put(&mut buf, 0x100, SIG_LOCAL_HEAP);
        put(&mut buf, 0x108, &11u64.to_le_bytes()); // data segment size: both names
        put(&mut buf, 0x118, &0x200u64.to_le_bytes()); // data segment address
        // B-tree v1 group node: one leaf entry → the SNOD.
        put(&mut buf, 0x300, SIG_BTREE_V1);
        put(&mut buf, 0x306, &1u16.to_le_bytes()); // entries used
        put(&mut buf, 0x308, &u64::MAX.to_le_bytes()); // left sibling
        put(&mut buf, 0x310, &u64::MAX.to_le_bytes()); // right sibling
        put(&mut buf, 0x320, &0x400u64.to_le_bytes()); // child0 → SNOD (after key0)
        // SNOD with two entries (name offset + object-header address).
        put(&mut buf, 0x400, SIG_SNOD);
        buf[0x404] = 1; // version
        put(&mut buf, 0x406, &2u16.to_le_bytes()); // symbol count
        put(&mut buf, 0x408, &0u64.to_le_bytes()); // entry0 name offset → "alpha"
        put(&mut buf, 0x410, &0xAAAAu64.to_le_bytes()); // entry0 OH address
        put(&mut buf, 0x430, &6u64.to_le_bytes()); // entry1 name offset → "beta"
        put(&mut buf, 0x438, &0xBBBBu64.to_le_bytes()); // entry1 OH address

        let mut body = Vec::new();
        body.extend_from_slice(&0x300u64.to_le_bytes()); // B-tree v1 address
        body.extend_from_slice(&0x100u64.to_le_bytes()); // local heap address
        let links = symbol_table_links(
            &buf,
            &body,
            (8, 8),
            BtreeK::default(),
            &mut ClaimedRanges::default(),
        )
        .unwrap();
        assert_eq!(
            links,
            vec![
                ("alpha".to_string(), 0xAAAA, NO_ORDER),
                ("beta".to_string(), 0xBBBB, NO_ORDER)
            ]
        );
    }

    #[test]
    fn rejects_bad_local_heap_signature() {
        let buf = vec![0u8; 64];
        let err =
            local_heap_data_segment(&buf, 0, (8, 8), &mut ClaimedRanges::default()).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)));
    }

    #[test]
    fn rejects_cyclic_btree_v1() {
        // An internal node (level 1) whose only child points back at itself must
        // terminate via the visit budget rather than recursing forever.
        let mut buf = vec![0u8; 64];
        put(&mut buf, 0, SIG_BTREE_V1);
        buf[5] = 1; // level 1 (internal)
        put(&mut buf, 6, &1u16.to_le_bytes()); // one entry
        // key0 @24, child0 @32 left at 0 → self-reference.
        let mut out = Vec::new();
        let err = collect_snods(&buf, 0, (8, 8), 32, &mut out, &mut ClaimedRanges::default())
            .unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)));
    }

    /// A group whose symbol table has more than the 4,096 B-tree nodes this
    /// reader visits is past its limit, not damaged (#2489): a root over
    /// 4,096 empty leaves is 4,097 nodes, and one over 4,095 is read.
    #[test]
    fn a_group_btree_past_this_readers_node_limit_is_a_limit() {
        fn tree(leaves: usize) -> Vec<u8> {
            let root_len = 8 + 16 + leaves * 16 + 8;
            let mut buf = vec![0u8; root_len + leaves * 32];
            put(&mut buf, 0, SIG_BTREE_V1);
            buf[5] = 1;
            put(&mut buf, 6, &(leaves as u16).to_le_bytes());
            for i in 0..leaves {
                let leaf = root_len + i * 32;
                put(&mut buf, 24 + i * 16 + 8, &(leaf as u64).to_le_bytes());
                put(&mut buf, leaf, SIG_BTREE_V1);
            }
            buf
        }
        let walk = |leaves| {
            let mut out = Vec::new();
            collect_snods(
                &tree(leaves),
                0,
                (8, 8),
                leaves,
                &mut out,
                &mut ClaimedRanges::default(),
            )
        };
        walk(4095).expect("4,096 nodes are read");
        let err = walk(4096).unwrap_err();
        assert!(
            matches!(
                &err,
                FieldglassError::Array(ArrayError::ListingMayBeTooLarge { what, limit: 4096, .. })
                    if *what == "B-tree nodes in one HDF5 group's symbol table"
            ),
            "{err:?}"
        );
    }

    /// A link name with no terminator in the 64 KiB this reader scans is
    /// past its limit when the heap and the file hold more (#2489); a name
    /// that runs off the end of the heap or of the file is damage.
    #[test]
    fn a_link_name_past_this_readers_limit_is_a_limit() {
        const MAX: usize = 64 << 10;
        let name = |file: &[u8], size: usize| {
            read_heap_name(
                file,
                HeapSegment {
                    address: 0,
                    size: size as u64,
                },
                0,
            )
        };
        let long = vec![b'a'; 2 * MAX];
        let err = name(&long, 2 * MAX).unwrap_err();
        assert!(
            matches!(
                &err,
                FieldglassError::Array(ArrayError::ListingMayBeTooLarge { what, limit, .. })
                    if *what == "bytes in one HDF5 link name" && *limit == MAX as u64
            ),
            "{err:?}"
        );
        // The longest name scanned is read.
        let mut at_max = long.clone();
        at_max[MAX - 1] = 0;
        assert_eq!(name(&at_max, 2 * MAX).unwrap().len(), MAX - 1);
        // The heap ends first, or the file does.
        let err = name(&long, MAX).unwrap_err();
        assert!(
            err.to_string().contains("past the end of its local heap"),
            "{err}"
        );
        let err = name(&long[..MAX / 2], 2 * MAX).unwrap_err();
        assert!(
            err.to_string().contains("past the end of the file"),
            "{err}"
        );
    }

    #[test]
    fn rejects_a_group_btree_child_at_the_wrong_level() {
        // A level-2 root whose one child is a level-0 leaf, which would have
        // its symbol-table node address taken as a level-1 node's children
        // (#2126).
        let mut buf = vec![0u8; 0x200];
        for (at, level, child) in [(0x00, 2u8, 0x40u64), (0x40, 0, 0x100)] {
            put(&mut buf, at, SIG_BTREE_V1);
            buf[at + 5] = level;
            put(&mut buf, at + 6, &1u16.to_le_bytes()); // one entry
            put(&mut buf, at + 8, &u64::MAX.to_le_bytes()); // left sibling
            put(&mut buf, at + 16, &u64::MAX.to_le_bytes()); // right sibling
            put(&mut buf, at + 32, &child.to_le_bytes()); // child0, after key0
        }
        let mut out = Vec::new();
        let err = collect_snods(&buf, 0, (8, 8), 32, &mut out, &mut ClaimedRanges::default())
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("group B-tree node at level 0 where its parent expects 1"),
            "{err}"
        );
        assert!(out.is_empty(), "nothing collected: {out:?}");
    }

    #[test]
    fn address_past_eof_errors_without_panic() {
        let buf = vec![0u8; 16];
        assert!(FileCursor::at(&buf, 4096).is_err());
        let mut body = Vec::new();
        body.extend_from_slice(&4096u64.to_le_bytes());
        body.extend_from_slice(&4096u64.to_le_bytes());
        let mut file = ClaimedRanges::default();
        assert!(symbol_table_links(&buf, &body, (8, 8), BtreeK::default(), &mut file).is_err());
    }

    #[test]
    fn undefined_address_detection() {
        assert!(object_header::is_undefined_address(u64::MAX, 8));
        assert!(object_header::is_undefined_address(0xFFFF, 2));
        assert!(!object_header::is_undefined_address(0x1234, 8));
    }

    // Moved from `tests/hdf5_group_traversal.rs` (#1076): the child listing and
    // the object-header walk are crate-private.
    /// Every child address points at a walkable object header.
    #[test]
    fn child_addresses_are_real_object_headers() {
        const V1_SYMBOLTABLE: &[u8] = include_bytes!("../../tests/fixtures/hdf5_v1_symboltable.h5");
        const V2_LINKINFO: &[u8] = include_bytes!("../../tests/fixtures/hdf5_v2_linkinfo.h5");
        for bytes in [V1_SYMBOLTABLE, V2_LINKINFO] {
            let probe = crate::hdf5::probe(bytes).expect("recognized HDF5");
            let children = list_root_children(bytes, &probe).expect("list root children");
            assert!(!children.is_empty(), "the fixture has children");
            for child in children {
                let (name, addr) = (child.name, child.object_header_address);
                object_header::walk(bytes, addr, probe.offset_size, probe.length_size)
                    .unwrap_or_else(|e| {
                        panic!("child {name} @ {addr:#x} should be a real header: {e}")
                    });
            }
        }
    }
}
