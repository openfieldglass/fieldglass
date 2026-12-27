//! A version-2 B-tree internal node stores each child's record count in one
//! width for the whole tree, the leaf's, as libhdf5 writes and reads it
//! (#2545). The reader sized it per level, so in a tree of depth 2 or more
//! whose leaf holds 256 or more records it read the root's pointers a byte
//! short each and took the node for damaged at its checksum.
//!
//! Fixture from `tools/build_hdf5_btree_v2_wide_count_fixture.py`: a group
//! `g` of 49 int32 datasets `d00` to `d48` (each equal to its index) and
//! 1,000 soft links, whose 1,049-link name index was rewritten as a depth-2
//! tree of 4096-byte nodes. A leaf holds 371 records, so every count is 2
//! bytes; the root's counts of its level-1 children (at most 194) are 1 byte
//! when sized per level. h5py lists every link and reads every dataset, and
//! refuses the same tree written with per-level widths.

use fieldglass_netcdf::NetcdfReader;

const FIXTURE: &[u8] = include_bytes!("fixtures/hdf5_btree_v2_wide_count.h5");

#[test]
fn a_depth_two_tree_of_wide_leaves_lists_every_link() {
    let reader = NetcdfReader::from_bytes(FIXTURE.to_vec()).expect("opens");
    let view = reader.view().expect("view");
    let mut decoded: Vec<(String, Vec<Option<f64>>)> = view
        .vars
        .iter()
        .map(|v| {
            (
                v.name().to_string(),
                reader.decode_variable_raw(v.decode_index).expect("decodes"),
            )
        })
        .collect();
    decoded.sort_by(|x, y| x.0.cmp(&y.0));
    // What h5py reads: every dataset, valued at its index. The 1,000 soft
    // links are walked in the tree but are not variables.
    let expected: Vec<(String, Vec<Option<f64>>)> = (0..49)
        .map(|i| (format!("/g/d{i:02}"), vec![Some(f64::from(i))]))
        .collect();
    assert_eq!(decoded, expected);
}
