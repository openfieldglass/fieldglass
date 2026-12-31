//! A reader for WMO BUFR (FM 94) observations, and the WMO tables it reads
//! them with.
//!
//! # Reading a file
//!
//! [`BufrReader`] scans a file for its messages and reads sections 0 to 3 of
//! each: who made it, what it holds, its table versions and typical time, its
//! subset count and flags, and its descriptors. Every `BUFR` it finds is
//! listed, and one it can't read carries a [`Refusal`] saying why, so a file
//! with one broken message still lists the others.
//! [`BufrReader::expanded_descriptors`] expands a message's descriptors
//! through Table D into an [`Expansion`] that keeps the replication
//! structure, within [`MAX_NESTING`] and [`MAX_EXPANDED_DESCRIPTORS`].
//!
//! It reads editions 3 and 4.
//!
//! # Reading the data
//!
//! [`BufrReader::subset`] decodes one data subset, one report, of a message
//! into a [`Subset`]: its [`Entry`]s in descriptor order, each element with
//! its [`Value`] and each replication with its repetitions. The Table C
//! operators 2 01, 2 02, 2 03, 2 05, 2 06, 2 07 and 2 08 are applied, not
//! listed, and a delayed replication's count is read from the data. Every
//! bit set is a missing value, except in an element one bit wide. A crafted
//! message can ask for a great many repetitions from a few bits, so a
//! subset's decode stops at [`MAX_SUBSET_DESCRIPTORS`], and a message's at
//! [`MAX_MESSAGE_DESCRIPTORS`].
//!
//! A compressed message stores each element once for all its subsets, as a
//! local reference value and one increment per subset. Its subsets read
//! exactly as the same message's would uncompressed.
//!
//! ```
//! use fieldglass_bufr::BufrReader;
//!
//! # fn main() -> Result<(), fieldglass_bufr::FieldglassError> {
//! # let bytes = Vec::new();
//! let reader = BufrReader::from_bytes(bytes)?;
//! for message in reader.messages() {
//!     if let Some(refusal) = message.refusal() {
//!         println!("message {}: {}", message.index(), refusal.reason());
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Tables
//!
//! A BUFR message can't be read without tables. Its section 3 lists
//! descriptors, and each one means something only through a table: Table B
//! gives an element's name, unit, scale, reference value and width in bits,
//! Table D expands a sequence into other descriptors, and Table C lists the
//! operators that change how later elements are read. The code and flag
//! tables say what a coded value means.
//!
//! This crate holds those tables, generated from the WMO's own
//! machine-readable release, and the lookups over them, in [`tables`]. A
//! message names the master table version it was encoded with, and a few
//! entries changed over the years, so every Table B and Table D lookup takes
//! that version.
//!
//! Descriptors in the part of each table reserved for local use mean what
//! the originating center's own tables say. The crate bundles DWD's and
//! ECMWF's local tables, looked up by the center, sub-center and local
//! table version section 1 names (`tables::local_table`), and a file may
//! carry its own tables in DX tables messages (data category 11, with a
//! zeroed date), as NCEP's do, which the reader applies to the messages
//! after them (`Message::file_tables`). A local descriptor that no table read defines
//! is a refusal naming the local table the reader lacks.
//!
//! # Features
//!
//! - `wmo-tables` (default): Tables B, C and D, and the reader, which needs
//!   them.
//! - `code-tables` (default): the code and flag tables, which are larger and
//!   which a decoder doesn't need to read values.
//!
//! Both are on by default, so a plain dependency has every table. A host
//! that counts bytes, such as a wasm build, takes the crate with
//! `default-features = false` and names the features it wants: the code and
//! flag tables add about 300 KB to an optimized wasm module.
//!
//! # Sources
//!
//! The latest tables, and the older definitions from master table version 31
//! on, come from the WMO's `wmo-im/BUFR4` repository (MIT). The older
//! definitions of versions 2 to 30 come from the copies in eccodes'
//! definitions (Apache-2.0), since the WMO repository starts at version 31.
//! The local tables of DWD and ECMWF come from eccodes' definitions too.
//! The `NOTICE` file carries both licenses.

#[cfg(feature = "wmo-tables")]
mod decode;
mod descriptor;
#[cfg(feature = "wmo-tables")]
mod expand;
#[cfg(feature = "wmo-tables")]
mod file_tables;
#[cfg(feature = "wmo-tables")]
mod message;
#[cfg(feature = "wmo-tables")]
mod operators;
#[cfg(feature = "wmo-tables")]
mod reader;
pub mod tables;

#[cfg(all(feature = "wmo-tables", feature = "code-tables"))]
pub use decode::FlagMeaning;
#[cfg(feature = "wmo-tables")]
pub use decode::{
    ElementEntry, Entry, MAX_MESSAGE_DESCRIPTORS, MAX_SUBSET_DESCRIPTORS,
    MAX_TABLES_MESSAGE_DESCRIPTORS, NewReference, ReplicationEntry, Subset, Value,
};
pub use descriptor::Descriptor;
#[cfg(feature = "wmo-tables")]
pub use expand::{
    Expansion, MAX_EXPANDED_DESCRIPTORS, MAX_NESTING, MAX_SCAN_DESCRIPTORS, Node, Replication,
    ReplicationCount,
};
pub use fieldglass_core::{ByteRange, ByteSource, FieldglassError, FieldglassErrorLocation};
#[cfg(feature = "wmo-tables")]
pub use message::{
    DataDescription, Identification, Message, Refusal, RefusalKind, TypicalTime, Year,
};
#[cfg(feature = "wmo-tables")]
pub use reader::BufrReader;
