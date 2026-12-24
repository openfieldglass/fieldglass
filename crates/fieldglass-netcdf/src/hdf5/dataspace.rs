//! HDF5 dataspace message (`0x0001`) decoder (issue #39, under #33). Decodes a
//! dataset's shape — rank, current dimensions, and maximum dimensions — for the
//! scalar and simple classes that NetCDF-4 uses.
//!
//! Two message versions exist and both bundled fixtures exercise one each:
//!
//! * **Version 1** — `version(1) rank(1) flags(1)` then 5 reserved bytes
//!   (8-byte header); scalar is inferred from `rank == 0`.
//! * **Version 2** — `version(1) rank(1) flags(1) type(1)` (4-byte header) with
//!   an explicit class byte (0 = scalar, 1 = simple, 2 = null). Only a
//!   simple dataspace has a rank above 0; a scalar or null one that states
//!   one is damage (#2323).
//!
//! After the header come `rank` current dimensions, then — if the "max dims"
//! flag is set — `rank` maximum dimensions, each a length-sized integer. A
//! maximum dimension of all-ones is `H5S_UNLIMITED`, surfaced as `None`. Any
//! other maximum is at least its current dimension, or the message is
//! damaged (#2399).
//!
//! Reference: HDF5 file format specification version 4.0, IV.A.3.b "The
//! Dataspace Message".

use super::object_header::{all_ones, read_uint_le};
use fieldglass_core::FieldglassError;

/// Decoded dataset shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dataspace {
    /// A scalar dataspace — one element, no dimensions. `dims` is then empty,
    /// which a rank-0 *simple* dataspace also is, so the flag distinguishes
    /// them.
    pub is_scalar: bool,
    /// Current size of each dimension (empty for scalar).
    pub dims: Vec<u64>,
    /// Maximum size of each dimension; `None` is `H5S_UNLIMITED`.
    pub max_dims: Vec<Option<u64>>,
}

// Dataspace class codes (version-2 "type" byte).
const CLASS_SCALAR: u8 = 0;
const CLASS_SIMPLE: u8 = 1;
const CLASS_NULL: u8 = 2;

/// Decode a dataspace message body. `length_size` is the superblock's "size of
/// lengths", the width of each dimension field.
pub(crate) fn decode(body: &[u8], length_size: u8) -> Result<Dataspace, FieldglassError> {
    let version = *body
        .first()
        .ok_or_else(|| FieldglassError::Parse("empty dataspace message".into()))?;
    let rank = *body
        .get(1)
        .ok_or_else(|| FieldglassError::Parse("truncated dataspace message".into()))?
        as usize;
    let flags = *body
        .get(2)
        .ok_or_else(|| FieldglassError::Parse("truncated dataspace message".into()))?;

    let (header_len, is_scalar) = match version {
        1 => (8, rank == 0),
        2 => {
            let class = *body
                .get(3)
                .ok_or_else(|| FieldglassError::Parse("truncated dataspace message".into()))?;
            match class {
                CLASS_SCALAR | CLASS_NULL if rank > 0 => {
                    return Err(rank_of_dimensionless(class, rank));
                }
                CLASS_SCALAR => (4, true),
                CLASS_SIMPLE => (4, false),
                // A null dataspace holds no elements: valid, and not read
                // here (#1061).
                CLASS_NULL => {
                    return Err(FieldglassError::UnsupportedSection(
                        "HDF5 null dataspace (class 2) is not read".into(),
                    ));
                }
                // HDF5 file format specification 4.0, IV.A.3.b: the classes
                // are 0 to 2. Any other is damage, not a class this build
                // declines (#2340).
                other => {
                    return Err(FieldglassError::Parse(format!(
                        "HDF5 dataspace class {other} is not one the format defines (0 to 2)"
                    )));
                }
            }
        }
        // HDF5 file format specification 4.0, IV.A.3.b "The Dataspace
        // Message": versions 1 and 2 are defined; 0 is not a version.
        other => {
            return Err(super::version_out_of_range(
                "dataspace message",
                other,
                1,
                2,
            ));
        }
    };

    let lsize = length_size as usize;
    let mut pos = header_len;
    let mut dims = Vec::with_capacity(rank);
    for _ in 0..rank {
        dims.push(read_uint_le(body, pos, lsize)?);
        pos += lsize;
    }

    let mut max_dims = Vec::new();
    if flags & 0x01 != 0 {
        for (axis, &current) in dims.iter().enumerate() {
            let raw = read_uint_le(body, pos, lsize)?;
            max_dims.push(if is_unlimited(raw, length_size) {
                None
            } else if current > raw {
                return Err(past_its_maximum(axis, current, raw));
            } else {
                Some(raw)
            });
            pos += lsize;
        }
    }

    Ok(Dataspace {
        is_scalar,
        dims,
        max_dims,
    })
}

/// A scalar or null dataspace that states a rank (#2323). HDF5 file format
/// specification 4.0, IV.A.3.b "The Dataspace Message", version 2: a scalar
/// dataspace is "a single, dimensionless element", a null one has "no
/// elements", and only a simple one has "a rank > 0". libhdf5 refuses it too
/// (`H5O__sdspace_decode`: "invalid rank for scalar or NULL dataspace").
/// Damage, not repaired: either the class or the rank may be the byte that is
/// wrong, and the two read as different shapes, so which one the writer meant
/// cannot be told. Version 1 has no class byte, and takes its class from the
/// rank, so it cannot disagree with it.
fn rank_of_dimensionless(class: u8, rank: usize) -> FieldglassError {
    let name = if class == CLASS_NULL {
        "null"
    } else {
        "scalar"
    };
    FieldglassError::Parse(format!(
        "HDF5 {name} dataspace states rank {rank}; a scalar or null dataspace has no dimensions"
    ))
}

/// A current extent past its maximum (#2399). HDF5 file format
/// specification 4.0, IV.A.3.b "The Dataspace Message": a dimension's
/// maximum extent "is the maximum extent of the dimension of the data as
/// stored in the file", unless it is the special "unlimited extent", so a
/// current extent above it is not one the dataset can have. libhdf5 refuses
/// it too (`H5O__sdspace_decode`: "dataspace dim 0 size of 5 is greater
/// than maxdim size of 4"). Damage, not repaired: either number may be the
/// one that is wrong, and taking the smaller would shorten the data.
fn past_its_maximum(axis: usize, current: u64, maximum: u64) -> FieldglassError {
    FieldglassError::Parse(format!(
        "HDF5 dataspace dimension {axis} is {current}, past its maximum of {maximum}"
    ))
}

/// `H5S_UNLIMITED` is encoded as all-ones in a length-sized field.
fn is_unlimited(value: u64, length_size: u8) -> bool {
    value == all_ones(length_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dims_field(dims: &[u64]) -> Vec<u8> {
        dims.iter().flat_map(|d| d.to_le_bytes()).collect()
    }

    #[test]
    fn decodes_v1_simple_with_max_dims() {
        // version 1, rank 2, flags = max-dims present, 5 reserved.
        let mut body = vec![1u8, 2, 0x01, 0, 0, 0, 0, 0];
        body.extend(dims_field(&[3, 4]));
        body.extend(dims_field(&[3, 4]));
        let ds = decode(&body, 8).unwrap();
        assert!(!ds.is_scalar);
        assert_eq!(ds.dims, vec![3, 4]);
        assert_eq!(ds.max_dims, vec![Some(3), Some(4)]);
    }

    #[test]
    fn decodes_v1_scalar() {
        let body = vec![1u8, 0, 0x00, 0, 0, 0, 0, 0];
        let ds = decode(&body, 8).unwrap();
        assert!(ds.is_scalar);
        assert!(ds.dims.is_empty());
    }

    #[test]
    fn decodes_v1_unlimited_max_dim() {
        let mut body = vec![1u8, 1, 0x01, 0, 0, 0, 0, 0];
        body.extend(dims_field(&[4]));
        body.extend(dims_field(&[u64::MAX]));
        let ds = decode(&body, 8).unwrap();
        assert_eq!(ds.dims, vec![4]);
        assert_eq!(ds.max_dims, vec![None]);
    }

    #[test]
    fn decodes_v2_simple() {
        // version 2, rank 2, flags = max dims, type = simple.
        let mut body = vec![2u8, 2, 0x01, CLASS_SIMPLE];
        body.extend(dims_field(&[10, 10]));
        body.extend(dims_field(&[10, 10]));
        let ds = decode(&body, 8).unwrap();
        assert!(!ds.is_scalar);
        assert_eq!(ds.dims, vec![10, 10]);
    }

    #[test]
    fn decodes_v2_scalar() {
        let body = vec![2u8, 0, 0x00, CLASS_SCALAR];
        let ds = decode(&body, 8).unwrap();
        assert!(ds.is_scalar);
        assert!(ds.dims.is_empty());
    }

    /// A null dataspace is valid and not read; a class past it is not a
    /// dataspace class (#1061).
    #[test]
    fn a_null_dataspace_is_unsupported_and_an_undefined_class_is_corrupt() {
        let err = decode(&[2u8, 0, 0x00, CLASS_NULL], 8).unwrap_err();
        assert!(
            matches!(err, FieldglassError::UnsupportedSection(_)),
            "{err:?}"
        );
        let err = decode(&[2u8, 0, 0x00, 3], 8).unwrap_err();
        assert!(
            matches!(&err, FieldglassError::Parse(m)
                if m == "HDF5 dataspace class 3 is not one the format defines (0 to 2)"),
            "{err:?}"
        );
    }

    /// A scalar or null dataspace that states a rank is damage, whatever
    /// follows the header, and a simple one of the same rank is read (#2323).
    /// libhdf5 2.0.0, through h5py 3.16.0, refuses the same dataspace with
    /// "invalid rank for scalar or NULL dataspace".
    #[test]
    fn a_scalar_or_null_dataspace_that_states_a_rank_is_damage() {
        for class in [CLASS_SCALAR, CLASS_NULL] {
            for rank in [1u8, 2, 255] {
                // With its dimensions, and without: the rank alone decides.
                let mut body = vec![2u8, rank, 0x00, class];
                let err = decode(&body, 8).unwrap_err();
                assert!(
                    matches!(&err, FieldglassError::Parse(m) if m.contains("has no dimensions")),
                    "{class} {rank}: {err:?}"
                );
                body.extend(dims_field(&vec![4; usize::from(rank)]));
                let err = decode(&body, 8).unwrap_err();
                assert!(
                    matches!(&err, FieldglassError::Parse(m)
                        if m.contains(&format!("states rank {rank};"))),
                    "{class} {rank}: {err:?}"
                );
            }
        }
        let mut body = vec![2u8, 1, 0x00, CLASS_SIMPLE];
        body.extend(dims_field(&[4]));
        assert_eq!(decode(&body, 8).unwrap().dims, vec![4]);
    }

    #[test]
    fn a_dataspace_version_follows_the_specification() {
        // Version 0 is not a version; 3 and above may be a newer edition.
        let err = decode(&[0u8, 0, 0, 0, 0, 0, 0, 0], 8).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)), "{err:?}");
        for v in [3u8, 9, 255] {
            let err = decode(&[v, 0, 0, 0, 0, 0, 0, 0], 8).unwrap_err();
            assert!(
                matches!(err, FieldglassError::UnsupportedSection(_)),
                "{v}: {err:?}"
            );
        }
    }

    /// A current extent past its maximum is damage, in either version and on
    /// any axis (#2399). One at its maximum, below it, or under an unlimited
    /// maximum is read. libhdf5 2.0.0 refuses the same dataspace with
    /// "dataspace dim 0 size of 5 is greater than maxdim size of 4".
    #[test]
    fn a_current_extent_past_its_maximum_is_damage() {
        for version in [1u8, 2] {
            let head = if version == 1 {
                vec![1u8, 2, 0x01, 0, 0, 0, 0, 0]
            } else {
                vec![2u8, 2, 0x01, CLASS_SIMPLE]
            };
            let with = |dims: &[u64], max: &[u64]| {
                let mut body = head.clone();
                body.extend(dims_field(dims));
                body.extend(dims_field(max));
                decode(&body, 8)
            };
            for (dims, max, axis) in [([5, 4], [4, 4], 0), ([3, 5], [3, 4], 1)] {
                let err = with(&dims, &max).unwrap_err();
                assert!(
                    matches!(&err, FieldglassError::Parse(m) if m == &format!(
                        "HDF5 dataspace dimension {axis} is {}, past its maximum of {}",
                        dims[axis], max[axis]
                    )),
                    "v{version} {dims:?} {max:?}: {err:?}"
                );
            }
            let read = with(&[4, 4], &[4, 4]).unwrap();
            assert_eq!(read.max_dims, [Some(4), Some(4)]);
            let read = with(&[3, 9], &[4, u64::MAX]).unwrap();
            assert_eq!(read.max_dims, [Some(4), None]);
            // A 4-byte length: unlimited is all-ones in four bytes, and a
            // current extent above that maximum cannot be written.
            let mut body = head.clone();
            body.extend([5u8, 0, 0, 0, 4, 0, 0, 0]);
            body.extend([0xffu8; 4]);
            body.extend([4u8, 0, 0, 0]);
            assert_eq!(decode(&body, 4).unwrap().max_dims, [None, Some(4)]);
        }
    }

    #[test]
    fn rejects_truncated_dims() {
        // Claims rank 2 but supplies no dimension bytes.
        let body = vec![1u8, 2, 0x00, 0, 0, 0, 0, 0];
        let err = decode(&body, 8).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)));
    }

    // Moved here from `tests/hdf5_dataset_meta.rs` (#1076): per-dataset shape
    // and element type for both bundled HDF5 fixtures (#39), pinned against
    // the committed oracle / `ncdump -h`. The v1 fixture writes **dataspace
    // message version 1**, the v2 fixture **version 2**, so the two together
    // exercise both dataspace code paths. A dataspace's maximum dimensions are
    // not public output, so the check runs against `describe` itself.

    /// `(rank, dims, max_dims, nc_type)` per dataset name.
    type Shape = (usize, Vec<u64>, Vec<Option<u64>>, crate::NcType);

    const V1_SYMBOLTABLE: &[u8] = include_bytes!("../../tests/fixtures/hdf5_v1_symboltable.h5");
    const V2_LINKINFO: &[u8] = include_bytes!("../../tests/fixtures/hdf5_v2_linkinfo.h5");

    fn shapes(bytes: &[u8]) -> std::collections::BTreeMap<String, Shape> {
        let probe = crate::hdf5::probe(bytes).expect("recognized HDF5");
        crate::hdf5::group::list_root_children(bytes, &probe)
            .expect("list children")
            .into_iter()
            .map(|child| {
                let s = crate::hdf5::dataset::describe(bytes, child.object_header_address, &probe)
                    .unwrap_or_else(|e| panic!("describe {}: {e}", child.name));
                (
                    child.name,
                    (
                        s.dataspace.dims.len(),
                        s.dataspace.dims,
                        s.dataspace.max_dims,
                        s.datatype.nc_type,
                    ),
                )
            })
            .collect()
    }

    #[test]
    fn v1_dataset_shapes_match_oracle() {
        use crate::NcType;
        let s = shapes(V1_SYMBOLTABLE);
        assert_eq!(s["label"], (0, vec![], vec![], NcType::Char));
        assert_eq!(s["scalar_i32"], (0, vec![], vec![], NcType::Int));
        assert_eq!(s["temp_be_i32"], (1, vec![5], vec![Some(5)], NcType::Int));
        assert_eq!(s["temp_f32"], (1, vec![8], vec![Some(8)], NcType::Float));
        assert_eq!(s["temp_f64"], (1, vec![6], vec![Some(6)], NcType::Double));
        assert_eq!(
            s["temp_i32"],
            (2, vec![3, 4], vec![Some(3), Some(4)], NcType::Int)
        );
        assert_eq!(s["masked"], (1, vec![6], vec![Some(6)], NcType::Float));
        // `record` is the unlimited / chunked dimension.
        assert_eq!(s["record"], (1, vec![4], vec![None], NcType::Float));
    }

    #[test]
    fn v2_dataset_shapes_match_oracle() {
        use crate::NcType;
        let s = shapes(V2_LINKINFO);
        assert_eq!(
            s["chunked"],
            (2, vec![10, 10], vec![Some(10), Some(10)], NcType::Float)
        );
        assert_eq!(s["dense_attrs"], (1, vec![3], vec![Some(3)], NcType::Int));
        assert_eq!(s["label"], (0, vec![], vec![], NcType::Char));
        assert_eq!(s["temp_be_i32"], (1, vec![5], vec![Some(5)], NcType::Int));
        assert_eq!(s["temp_f64"], (1, vec![6], vec![Some(6)], NcType::Double));
        assert_eq!(s["record"], (1, vec![4], vec![None], NcType::Float));
    }

    /// The v1 and v2 fixtures genuinely use different dataspace message versions.
    #[test]
    fn both_dataspace_versions_decode() {
        assert_eq!(shapes(V1_SYMBOLTABLE).len(), 9);
        assert_eq!(shapes(V2_LINKINFO).len(), 10);
    }
}
