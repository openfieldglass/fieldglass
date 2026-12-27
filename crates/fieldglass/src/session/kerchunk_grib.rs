//! The GRIB decode behind kerchunk's `grib` codec (#2065).
//!
//! A kerchunk reference made by `scan_grib` describes each GRIB message as a
//! Zarr array whose one chunk is the message. `fieldglass-zarr` parses the
//! codec but reads no GRIB, since no format crate depends on another
//! (ADR-0010 decision 6), so it is handed this: the decode `Session` itself
//! uses for a GRIB message, over the bytes of the one chunk.
//!
//! What a chunk decodes to is the `(Nj, Ni)` array kerchunk declares, which
//! is the message's own raster (`Grib2Reader::decode_message_raster` and
//! its GRIB1 twin), in the order `GribDecode::decode` states: rows in the
//! order the message scans them, every row in the direction its first row
//! scans, so alternate-row scanning is undone, and a message that stores
//! columns read back into rows. kerchunk reshapes eccodes' `values`, which
//! keep the stored order, so for those two scanning modes the two differ,
//! and this follows the array's declared shape and its coordinates. The
//! coordinates kerchunk asks for with `var` `"latitude"` and `"longitude"`
//! come from the grid's geometry at each of those points, except on a lat/lon,
//! rotated lat/lon, Gaussian or Mercator grid whose rows scan east to west,
//! which `GridGeometry` does not place yet and which is refused.
//!
//! The grid the message states is checked against the one the array
//! declares before anything is decoded: a chunk of a few hundred bytes can
//! state a grid of millions of points, which is what a decode would
//! allocate for.

use fieldglass_core::error::counted;
use fieldglass_core::{FieldglassError, Format, GridGeometry, Scan, detect_from_bytes};
use fieldglass_zarr::{GribDecode, GribDecoded, GribOutput, GribRequest};

/// [`GribDecode`] over this build's GRIB readers. Holds nothing, so every
/// store a session opens can share one.
#[derive(Debug)]
pub(super) struct KerchunkGrib;

impl GribDecode for KerchunkGrib {
    fn decode(&self, request: GribRequest<'_>) -> Result<GribDecoded, FieldglassError> {
        // At byte 0 only: a chunk is one message, so bulletin framing in
        // front of it (which `detect_from_bytes` looks behind, #1998) means
        // the reference points at the wrong bytes.
        let message = request.message();
        let format = if message.starts_with(b"GRIB") {
            detect_from_bytes(message)
        } else {
            Format::Unknown
        };
        match format {
            #[cfg(feature = "grib1")]
            Format::Grib1 => grib1(request),
            #[cfg(feature = "grib2")]
            Format::Grib2 => grib2(request),
            #[cfg(not(feature = "grib1"))]
            Format::Grib1 => Err(no_reader("GRIB1")),
            #[cfg(not(feature = "grib2"))]
            Format::Grib2 => Err(no_reader("GRIB2")),
            _ => Err(FieldglassError::Parse(
                "this chunk of kerchunk's `grib` codec does not begin with a GRIB \
                 message, so the reference points at the wrong bytes"
                    .to_string(),
            )),
        }
    }
}

/// A message of an edition this build has no reader for.
#[cfg(not(all(feature = "grib1", feature = "grib2")))]
fn no_reader(edition: &str) -> FieldglassError {
    FieldglassError::UnsupportedSection(format!(
        "this chunk of kerchunk's `grib` codec is a {edition} message, and this build of \
         fieldglass has no reader for that edition"
    ))
}

/// The grid a message states, as `(Ni, Nj)`, checked against the one the
/// array declares before anything is decoded. `points` is the count the
/// message states besides, where its edition states one.
fn requested_grid(
    request: &GribRequest<'_>,
    reduced: bool,
    dimensions: Option<(u32, u32)>,
    points: Option<u64>,
) -> Result<(u32, u32), FieldglassError> {
    // A reduced grid's rows differ in length, so its stored points are no
    // rectangle. kerchunk declares `(Ny, Nx)`, which such a grid does not
    // state.
    if reduced {
        return Err(FieldglassError::UnsupportedSection(
            "this chunk of kerchunk's `grib` codec is a reduced grid, whose rows differ \
             in length, so it is not the rectangle the array declares"
                .to_string(),
        ));
    }
    let (ni, nj) = dimensions.ok_or_else(|| {
        FieldglassError::UnsupportedSection(
            "this chunk of kerchunk's `grib` codec is a message whose grid states no rows \
             and columns, so it is not the rectangle the array declares"
                .to_string(),
        )
    })?;
    let (rows, columns) = request.shape();
    if (nj as usize, ni as usize) != (rows, columns) {
        return Err(FieldglassError::Parse(format!(
            "this chunk of kerchunk's `grib` codec is a message whose grid is {} by {}, \
             and the array declares {rows} by {columns}",
            counted(nj, "row"),
            counted(ni, "column")
        )));
    }
    if let Some(points) = points
        && points != u64::from(ni) * u64::from(nj)
    {
        return Err(FieldglassError::Parse(format!(
            "this chunk of kerchunk's `grib` codec is a message that states {} on a grid \
             of {} by {}",
            counted(points, "point"),
            counted(nj, "row"),
            counted(ni, "column")
        )));
    }
    Ok((ni, nj))
}

/// The latitude or longitude of every point of an `ni` by `nj` raster, row by
/// row.
///
/// A lat/lon, rotated lat/lon, Gaussian or Mercator grid whose rows scan east
/// to west (Flag Table 3.4 bit 1) is refused: `GridGeometry` places those
/// families' columns west to east, so every point but the first of a row
/// would be placed wrongly. The test is the one
/// [`GridGeometry::reprojectable`] makes for the same reason. Its values
/// still read.
fn coordinates(
    geometry: Option<GridGeometry>,
    scan: Scan,
    output: GribOutput,
    (ni, nj): (u32, u32),
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let placed = geometry.filter(|geometry| geometry.dims() == Some((ni, nj)));
    let geometry = placed.ok_or_else(|| {
        FieldglassError::UnsupportedSection(
            "kerchunk's `grib` codec asks for this message's coordinates, and its grid is \
             not one this build can place"
                .to_string(),
        )
    })?;
    let corner_pinned = matches!(
        geometry,
        GridGeometry::LatLon(_)
            | GridGeometry::RotatedLatLon(_)
            | GridGeometry::Gaussian(_)
            | GridGeometry::Mercator(_)
    );
    if corner_pinned && !geometry.reprojectable(scan) {
        return Err(FieldglassError::UnsupportedSection(format!(
            "kerchunk's `grib` codec asks for this message's coordinates, and its {} grid \
             scans its rows east to west, which this build does not place yet; its values \
             still read",
            geometry.label()
        )));
    }
    let forward = geometry.forward_at();
    let latitude = matches!(output, GribOutput::Latitudes);
    let mut out = Vec::with_capacity(fieldglass_core::array::field_element_count(&[
        u64::from(ni),
        u64::from(nj),
    ])?);
    for j in 0..nj {
        for i in 0..ni {
            out.push(forward(i, j).map(|(lat, lon)| if latitude { lat } else { lon }));
        }
    }
    Ok(out)
}

/// What a message decodes to, once its grid is the requested one: its
/// raster, or a coordinate of it.
fn decoded(
    output: GribOutput,
    (ni, nj): (u32, u32),
    raster: impl FnOnce() -> Result<Vec<Option<f64>>, FieldglassError>,
    geometry: impl FnOnce() -> Option<GridGeometry>,
    scan: Scan,
) -> Result<GribDecoded, FieldglassError> {
    let values = match output {
        GribOutput::Values => raster()?,
        GribOutput::Latitudes | GribOutput::Longitudes => {
            coordinates(geometry(), scan, output, (ni, nj))?
        }
        // `GribOutput` is this workspace's own and grows only with a decode
        // here to match.
        _ => {
            return Err(FieldglassError::UnsupportedSection(
                "kerchunk's `grib` codec asks for an output this build does not decode".to_string(),
            ));
        }
    };
    Ok(GribDecoded::new(values, nj as usize, ni as usize))
}

/// Refuse anything but one whole message of one field: the chunk is the
/// message, as kerchunk splits a file into them.
fn one_message(message: &[u8], total_length: u64, fields: usize) -> Result<(), FieldglassError> {
    if total_length != message.len() as u64 {
        return Err(FieldglassError::Parse(format!(
            "this chunk of kerchunk's `grib` codec is {} bytes, and the GRIB message it \
             begins with states {total_length}, so the reference's range is not the message",
            message.len()
        )));
    }
    // kerchunk reads the first field of such a message and drops the rest;
    // which one is meant is not stated, so it is refused here (#2065).
    if fields != 1 {
        return Err(FieldglassError::UnsupportedSection(format!(
            "this chunk of kerchunk's `grib` codec is a GRIB2 message of {fields} fields, \
             and the codec names none of them"
        )));
    }
    Ok(())
}

#[cfg(feature = "grib2")]
fn grib2(request: GribRequest<'_>) -> Result<GribDecoded, FieldglassError> {
    let message = request.message();
    let reader = fieldglass_grib2::Grib2Reader::from_message_at(message.to_vec(), 0)?;
    let first = reader
        .message(0)
        .ok_or_else(|| FieldglassError::Parse("the GRIB2 message holds no field".to_string()))?;
    one_message(message, first.is().total_length, reader.message_count())?;
    let gds = first.gds();
    let grid = requested_grid(
        &request,
        gds.points_per_row().is_some(),
        gds.dimensions(),
        Some(u64::from(gds.num_data_points)),
    )?;
    decoded(
        request.output(),
        grid,
        || reader.decode_message_raster(0),
        || Some(GridGeometry::from(gds)),
        super::grib2_scan(first),
    )
}

#[cfg(feature = "grib1")]
fn grib1(request: GribRequest<'_>) -> Result<GribDecoded, FieldglassError> {
    let message = request.message();
    let reader = fieldglass_grib1::Grib1Reader::from_message_at(message.to_vec(), 0)?;
    let first = reader
        .messages()
        .first()
        .ok_or_else(|| FieldglassError::Parse("the GRIB1 message holds nothing".to_string()))?;
    one_message(message, u64::from(first.is().total_length), 1)?;
    let gds = first.gds();
    // GRIB1 states no point count in its grid section; the decode counts
    // from the grid itself, checked here.
    let grid = requested_grid(
        &request,
        gds.is_some_and(|gds| gds.points_per_row().is_some()),
        gds.and_then(|gds| gds.dimensions()),
        None,
    )?;
    decoded(
        request.output(),
        grid,
        || reader.decode_message_raster(0),
        || gds.map(GridGeometry::from),
        super::grib1_scan(first),
    )
}

#[cfg(test)]
mod tests {
    //! Run by every build with `zarr` and a GRIB edition, so an edition the
    //! build leaves out is refused by name there: the pre-push hook runs the
    //! library's tests with `grib2,zarr`. The decodes over real messages,
    //! and kerchunk's own references, are `tests/kerchunk_grib.rs`; the
    //! inputs here are written inline, because a published crate's library
    //! tests cannot reach another crate's fixtures.

    use super::*;

    /// The start of a GRIB message of `edition`: what detection reads, and
    /// nothing a reader can decode.
    fn header(edition: u8) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(b"GRIB");
        bytes[7] = edition;
        bytes
    }

    /// `message` asked for as the values of a 2 by 3 array.
    fn decode(message: &[u8]) -> Result<GribDecoded, FieldglassError> {
        let chunks = fieldglass_zarr::ChunkDecoder::from_v2_metadata(
            r#"{"zarr_format": 2, "shape": [2, 3], "chunks": [2, 3],
                "dtype": "<f8", "fill_value": null, "order": "C", "compressor": null,
                "filters": [{"id": "grib", "var": "v", "dtype": "float64"}]}"#,
        )
        .expect("the metadata builds");
        let codec = chunks.chain().grib().expect("the grib codec");
        KerchunkGrib.decode(GribRequest::new(message, codec, 2, 3))
    }

    /// An edition this build has no reader for is refused naming it; one it
    /// has goes to its reader, which refuses a bare header for what it is.
    #[test]
    fn an_edition_without_its_reader_is_refused_by_name() {
        for (edition, number, compiled) in [
            ("GRIB1", 1, cfg!(feature = "grib1")),
            ("GRIB2", 2, cfg!(feature = "grib2")),
        ] {
            let err = decode(&header(number)).expect_err("a bare header does not decode");
            let refused = matches!(&err, FieldglassError::UnsupportedSection(said)
            if said.contains(&format!(
                "is a {edition} message, and this build of fieldglass has no reader \
                 for that edition"
            )));
            assert_eq!(refused, !compiled, "{edition}: {err}");
        }
    }
}
