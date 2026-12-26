//! Dataset names by decode index, over the public API, for the HDF5 tests that
//! used to list the root group's datasets themselves (#1076).
//!
//! A decode index counts every dataset in traversal order; the reader says
//! how many there are, refusing the first index past them as out of range.
//! The resolved metadata names the variables with their index, and the
//! datasets it leaves out for their datatype with theirs, in `unsupported`
//! (#2059). The indices neither claims are pure dimensions (a dimension scale
//! with no values of its own), named in `dimensions`, in order, among the
//! `phony_dim_N` axes the reader names for datasets that have no scales.

// Each test binary uses a different part of this module.
#![allow(dead_code)]

use fieldglass_netcdf::{ByteSource, FieldglassError, NetcdfReader};

/// How many datasets the reader addresses, asked without decoding any.
pub(crate) fn dataset_count<S: ByteSource>(reader: &NetcdfReader<S>) -> usize {
    let mut count = 0;
    loop {
        match reader.variable_shape(count) {
            Err(FieldglassError::OutOfRange { index, .. }) if index == count => return count,
            _ => count += 1,
        }
    }
}

/// The name of every dataset, indexed by decode index.
///
/// Panics when the metadata cannot say which dataset an index is.
pub(crate) fn dataset_names<S: ByteSource>(reader: &NetcdfReader<S>) -> Vec<String> {
    let meta = reader.hdf5_metadata().expect("the metadata resolves");
    let total = dataset_count(reader);
    let mut names: Vec<Option<String>> = vec![None; total];
    for v in &meta.variables {
        let slot = names
            .get_mut(v.decode_index)
            .unwrap_or_else(|| panic!("{} has decode index {} of {total}", v.name, v.decode_index));
        *slot = Some(v.name.clone());
    }
    for u in &meta.unsupported {
        let slot = names
            .get_mut(u.decode_index)
            .unwrap_or_else(|| panic!("{} has decode index {} of {total}", u.name, u.decode_index));
        assert!(
            slot.is_none(),
            "{} shares decode index {}",
            u.name,
            u.decode_index
        );
        *slot = Some(u.name.clone());
    }
    // The anonymous axes the reader names for a dataset with no dimension
    // scales are not datasets.
    let left_out: Vec<String> = meta
        .dimensions
        .iter()
        .filter(|d| !meta.variables.iter().any(|v| v.name == d.name))
        .filter(|d| {
            !d.name
                .rsplit('/')
                .next()
                .unwrap_or("")
                .starts_with("phony_dim_")
        })
        .map(|d| d.name.clone())
        .collect();
    // In traversal order: depth first, each group's members in name order,
    // which comparing the paths segment by segment gives. The metadata
    // lists dimensions in `_Netcdf4Dimid` order, which need not be that.
    let mut left_out = left_out;
    left_out.sort_by(|a, b| {
        a.trim_start_matches('/')
            .split('/')
            .cmp(b.trim_start_matches('/').split('/'))
    });
    assert_eq!(
        names.iter().filter(|n| n.is_none()).count(),
        left_out.len(),
        "the indices no variable or left-out dataset claims are the pure dimensions"
    );
    let mut left_out = left_out.into_iter();
    names
        .into_iter()
        .map(|slot| {
            slot.or_else(|| left_out.next())
                .expect("every decode index is named")
        })
        .collect()
}

/// The decode index of the dataset called `name`.
pub(crate) fn dataset_index<S: ByteSource>(reader: &NetcdfReader<S>, name: &str) -> usize {
    dataset_names(reader)
        .iter()
        .position(|n| n == name)
        .unwrap_or_else(|| panic!("no dataset {name}"))
}

/// Every dataset decoded, by decode index: index 0 upward until the reader
/// says the index is out of range.
pub(crate) fn decode_each<S: ByteSource>(
    reader: &NetcdfReader<S>,
) -> Vec<Result<Vec<Option<f64>>, FieldglassError>> {
    let mut out = Vec::new();
    loop {
        match reader.decode_variable_raw(out.len()) {
            Err(FieldglassError::OutOfRange { index, .. }) if index == out.len() => return out,
            other => out.push(other),
        }
    }
}

/// The Jenkins lookup3 hash HDF5 checksums metadata with
/// (`H5_checksum_lookup3`, initial value 0).
pub(crate) fn lookup3(data: &[u8]) -> u32 {
    let mut a = 0xdead_beef_u32.wrapping_add(data.len() as u32);
    let (mut b, mut c) = (a, a);
    let word = |s: &[u8]| {
        let mut w = [0u8; 4];
        w[..s.len()].copy_from_slice(s);
        u32::from_le_bytes(w)
    };
    let mut k = data;
    while k.len() > 12 {
        a = a.wrapping_add(word(&k[0..4]));
        b = b.wrapping_add(word(&k[4..8]));
        c = c.wrapping_add(word(&k[8..12]));
        a = a.wrapping_sub(c) ^ c.rotate_left(4);
        c = c.wrapping_add(b);
        b = b.wrapping_sub(a) ^ a.rotate_left(6);
        a = a.wrapping_add(c);
        c = c.wrapping_sub(b) ^ b.rotate_left(8);
        b = b.wrapping_add(a);
        a = a.wrapping_sub(c) ^ c.rotate_left(16);
        c = c.wrapping_add(b);
        b = b.wrapping_sub(a) ^ a.rotate_left(19);
        a = a.wrapping_add(c);
        c = c.wrapping_sub(b) ^ b.rotate_left(4);
        b = b.wrapping_add(a);
        k = &k[12..];
    }
    if k.is_empty() {
        return c;
    }
    a = a.wrapping_add(word(&k[..k.len().min(4)]));
    b = b.wrapping_add(k.get(4..).map_or(0, |s| word(&s[..s.len().min(4)])));
    c = c.wrapping_add(k.get(8..).map_or(0, word));
    c ^= b;
    c = c.wrapping_sub(b.rotate_left(14));
    a ^= c;
    a = a.wrapping_sub(c.rotate_left(11));
    b ^= a;
    b = b.wrapping_sub(a.rotate_left(25));
    c ^= b;
    c = c.wrapping_sub(b.rotate_left(16));
    a ^= c;
    a = a.wrapping_sub(c.rotate_left(4));
    b ^= a;
    b = b.wrapping_sub(a.rotate_left(14));
    c ^= b;
    c = c.wrapping_sub(b.rotate_left(24));
    c
}

/// Where the checksum of the block at `start` sits: the first end, within
/// `limit` bytes, whose stored lookup3 matches everything from `start` to it.
pub(crate) fn checksum_end(file: &[u8], start: usize, limit: usize) -> Option<usize> {
    (start + 4..(start + limit).min(file.len().saturating_sub(4))).find(|&end| {
        lookup3(&file[start..end]) == u32::from_le_bytes(file[end..end + 4].try_into().unwrap())
    })
}

/// Write `now` at `at`, inside the block at `start`, and re-checksum the
/// block, as a writer would: for a test whose damage is a field the checksum
/// vouches for, not the checksum (#2518).
pub(crate) fn patch_resealed(file: &mut [u8], start: usize, at: usize, now: &[u8]) {
    let end = checksum_end(file, start, 1 << 16)
        .unwrap_or_else(|| panic!("no checksum found for the block at {start}"));
    assert!(
        at + now.len() <= end,
        "the patch is in the block at {start}"
    );
    file[at..at + now.len()].copy_from_slice(now);
    let sum = lookup3(&file[start..end]);
    file[end..end + 4].copy_from_slice(&sum.to_le_bytes());
}
