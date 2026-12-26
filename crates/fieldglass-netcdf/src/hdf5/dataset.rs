//! Per-dataset shape + element type (issue #39, under #33). Ties together the
//! dataspace and datatype message decoders: given a dataset's object-header
//! address, walk the header and decode its Dataspace (`0x0001`) and Datatype
//! (`0x0003`) messages. This is the hook #33 will use to populate
//! `DatasetMeta.dimensions` / `.datatype` for NetCDF-4 files.

use super::Hdf5Probe;
use super::dataspace::{self, Dataspace};
use super::datatype::{self, Datatype};
use super::filter::FilterPipeline;
use super::layout::{self, DataLayout};
use super::object_header::ObjectHeader;
use super::shared::{self, SharedReads};
use super::source;
use super::values;
use fieldglass_core::FieldglassError;
use fieldglass_core::array::LeftOutCause;
use fieldglass_core::bytes::ByteSource;
use std::collections::HashSet;
use std::sync::Arc;

const MSG_DATASPACE: u16 = 0x0001;
const MSG_DATATYPE: u16 = 0x0003;
const MSG_DATA_LAYOUT: u16 = 0x0008;
const MSG_FILTER_PIPELINE: u16 = 0x000B;

/// The decoded shape and element type of a dataset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DatasetShape {
    /// The dataset's decoded shape.
    pub dataspace: Dataspace,
    /// The dataset's decoded element type.
    pub datatype: Datatype,
}

/// Describe the dataset whose object header is at `object_header_address`.
pub(crate) fn describe<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
) -> Result<DatasetShape, FieldglassError> {
    describe_with_header(
        source,
        object_header_address,
        probe,
        &mut SharedReads::default(),
    )
    .map(|(shape, _)| shape)
}

/// [`describe`], with the object header it read, so a caller that wants
/// another of its messages (the listing's filter check, #1855) need not read
/// the header again: a source that gives no identity is not served from the
/// probe's memo, and would be walked twice. A shared message is read
/// through `shared`, the traversal's (#2290).
pub(crate) fn describe_with_header<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    shared: &mut SharedReads,
) -> Result<(DatasetShape, Arc<ObjectHeader>), FieldglassError> {
    let header = probe.header(source, object_header_address)?;
    let shape = shape_in(source, probe, &header, shared)?;
    Ok((shape, header))
}

/// The shape and element type `header`, a dataset's object header, states:
/// its dataspace and datatype messages decoded, a shared one read through
/// `shared` (#2290). The header is read already, so an error here is about
/// those two messages, which the listing tells from damage to the header
/// itself (#2331): a [`FieldglassError::Parse`] is damage to one of them,
/// and leaves the one dataset out.
///
/// The data layout is checked here too (#2403): a dataset with none, one
/// whose layout message does not parse, or one whose layout cannot hold the
/// dataset ([`values::check_layout`]) is damage, as libhdf5 refuses to open
/// the first three. A layout this build does not read, such as a virtual
/// dataset's, is not refused here: a read of the dataset refuses it.
pub(crate) fn shape_in<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    header: &ObjectHeader,
    shared: &mut SharedReads,
) -> Result<DatasetShape, FieldglassError> {
    // A shared message is read through to the one it names (#2290).
    let mut body = |msg_type: u16, label: &str| {
        shared::find(source, probe, header, msg_type, shared).unwrap_or_else(|| {
            Err(FieldglassError::Parse(format!(
                "dataset has no {label} message"
            )))
        })
    };

    let dataspace = dataspace::decode(&body(MSG_DATASPACE, "dataspace")?, probe.length_size)?;
    // A float whose offset or precision is read past is listed, and its
    // finding made when asked (`NetcdfReader::float_findings`, #2413).
    let (datatype, _) = datatype::decode_repairing(&body(MSG_DATATYPE, "datatype")?)?;
    // A data layout is never shared: the walker refuses one flagged so.
    let layout = header
        .messages
        .iter()
        .find(|m| m.msg_type == MSG_DATA_LAYOUT)
        .ok_or_else(|| FieldglassError::Parse("dataset has no data layout".into()))?;
    match layout::decode(&layout.body, probe) {
        Ok(layout) => values::check_layout(&layout, &dataspace.dims, datatype.size as usize)?,
        Err(e @ FieldglassError::Parse(_)) => return Err(e),
        Err(_) => {}
    }
    Ok(DatasetShape {
        dataspace,
        datatype,
    })
}

/// The dataspace of the dataset at `object_header_address`, its shared
/// message read through `shared` (#2290), for a dataset [`describe`]
/// declined after reading it: one whose datatype is outside the subset may
/// still be a dimension scale, which a dimension takes its length from
/// (#2273).
pub(crate) fn dataspace_of<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    shared: &mut SharedReads,
) -> Result<Dataspace, FieldglassError> {
    let header = probe.header(source, object_header_address)?;
    let body =
        shared::find(source, probe, &header, MSG_DATASPACE, shared).unwrap_or_else(|| {
            Err(FieldglassError::Parse(
                "dataset has no dataspace message".into(),
            ))
        })?;
    dataspace::decode(&body, probe.length_size)
}

/// The dataspace of the dataset at `object_header_address`, which
/// [`describe`] declined for its datatype, when netCDF-C reads a dataset of
/// that datatype as a variable ([`datatype::netcdf_c_reads`]), or `None`
/// when it does not: such a dataset is on no dimension of netCDF-C's
/// (#2491). Both messages are read from one walk of the header, through
/// `shared` (#2290), and nothing of the dataset's data is read. `committed`
/// holds the file's committed datatypes ([`committed_type`]).
pub(crate) fn declined_dataspace<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    shared: &mut SharedReads,
    committed: &HashSet<Vec<u8>>,
) -> Result<Option<Dataspace>, FieldglassError> {
    let header = probe.header(source, object_header_address)?;
    let mut body = |msg_type: u16, label: &str| {
        shared::find(source, probe, &header, msg_type, shared).unwrap_or_else(|| {
            Err(FieldglassError::Parse(format!(
                "dataset has no {label} message"
            )))
        })
    };
    if !datatype::netcdf_c_reads(&body(MSG_DATATYPE, "datatype")?, committed) {
        return Ok(None);
    }
    dataspace::decode(&body(MSG_DATASPACE, "dataspace")?, probe.length_size).map(Some)
}

/// The datatype message of the committed datatype at `object_header_address`,
/// cut to its own length, for the set [`declined_dataspace`] takes, or `None`
/// when netCDF-C reads no type of it ([`datatype::committed_type`]) or its
/// header does not read. A source that fails a read is an error.
pub(crate) fn committed_type<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    shared: &mut SharedReads,
) -> Result<Option<Vec<u8>>, FieldglassError> {
    let kept = |e: FieldglassError| if source::failed(&e) { Err(e) } else { Ok(None) };
    let header = match probe.header(source, object_header_address) {
        Ok(header) => header,
        Err(e) => return kept(e),
    };
    match shared::find(source, probe, &header, MSG_DATATYPE, shared) {
        Some(Ok(body)) => Ok(datatype::committed_type(&body)),
        Some(Err(e)) => kept(e),
        None => Ok(None),
    }
}

/// The dataset's storage, read from its header alone (#2059): its dataspace,
/// its data layout, and its filter pipeline, empty when it has none.
///
/// Errors where a read of the dataset would refuse its layout: a layout
/// message version or class this reader does not decode, or one that does
/// not parse.
pub(crate) fn storage<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
) -> Result<(Dataspace, DataLayout, FilterPipeline), FieldglassError> {
    let header = probe.header(source, object_header_address)?;
    // A shared message is read through to the one it names (#2290). A data
    // layout is never shared: the walker refuses one flagged so.
    let mut reads = SharedReads::default();
    let mut body =
        |msg_type: u16| shared::find(source, probe, &header, msg_type, &mut reads).transpose();
    let dataspace = dataspace::decode(
        &body(MSG_DATASPACE)?
            .ok_or_else(|| FieldglassError::Parse("dataset has no dataspace message".into()))?,
        probe.length_size,
    )?;
    let layout = layout::decode(
        &body(MSG_DATA_LAYOUT)?
            .ok_or_else(|| FieldglassError::Parse("dataset has no data layout".into()))?,
        probe,
    )?;
    let pipeline = match body(MSG_FILTER_PIPELINE)? {
        Some(b) => FilterPipeline::decode(&b)?,
        None => FilterPipeline::default(),
    };
    Ok((dataspace, layout, pipeline))
}

/// Why [`describe`] declined the dataset at `object_header_address` as
/// unimplemented, as a code, when what declined it is the datatype (#1129).
/// `refused` is the error `describe` returned.
///
/// The dataspace is decoded first, so a dataset whose dataspace and datatype
/// are both outside the subset was refused for its dataspace; the datatype's
/// own refusal must be the one `describe` returned for its code to apply.
/// Asked only of a dataset already declined, so the header is read again
/// here rather than every describe carrying the datatype's bytes out.
///
/// The source failing that read is the `Err` (#2491), so a read that fails
/// fails the listing, as it fails `describe`, rather than leaving the
/// dataset out with no code ([`source::failed`]). Anything else the read
/// meets is `Ok(None)`.
pub(crate) fn unsupported_cause<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    refused: &FieldglassError,
) -> Result<Option<LeftOutCause>, FieldglassError> {
    let header = match probe.header(source, object_header_address) {
        Ok(header) => header,
        Err(e) if source::failed(&e) => return Err(e),
        Err(_) => return Ok(None),
    };
    let body = match shared::find(
        source,
        probe,
        &header,
        MSG_DATATYPE,
        &mut SharedReads::default(),
    ) {
        Some(Ok(body)) => body,
        Some(Err(e)) if source::failed(&e) => return Err(e),
        Some(Err(_)) | None => return Ok(None),
    };
    let Err(declined) = datatype::decode(&body) else {
        return Ok(None);
    };
    if declined.to_string() != refused.to_string() {
        return Ok(None);
    }
    Ok(datatype::unsupported_cause(&body))
}
