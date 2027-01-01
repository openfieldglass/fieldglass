//! A NetCDF-4 variable on anonymous axes, in a file with a dimension scale
//! named `phony_dim_0`, is offered on axes of its own lengths and reads its
//! own values (#2640). Before, it was offered on the scale's `phony_dim_0`
//! of 7, and a read gave its 20 values and then eight 0.0 that are not in
//! the file. The reader-level cases and the netCDF-C oracle are in
//! `fieldglass-netcdf`'s `tests/phony_name_taken.rs`.

use fieldglass::{DecodeOptions, Selection, Session};

const FLAT: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_phony_name_taken.nc");
const IN_CHILD: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_phony_name_taken_in_child.nc");

/// `name`'s axes as a host is handed them, and its values read whole.
fn offered(bytes: &[u8], name: &str) -> (Vec<(String, u64)>, Vec<f64>) {
    let session = Session::open(bytes.to_vec()).expect("the file opens");
    let variables = session.variables();
    let row = variables
        .iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"));
    let dims = row
        .dims
        .iter()
        .map(|d| (d.name.clone(), d.length))
        .collect();
    let field = session
        .decode_slice(
            row.index,
            0,
            1,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .unwrap_or_else(|e| panic!("{name} decodes: {e}"));
    assert!(
        field.mask.iter().all(|&m| m == 1),
        "every value of {name} is in the file"
    );
    (dims, field.values.to_f64().into_owned())
}

/// `b`'s axes, under `group`'s path as a nested group's dimensions are
/// named, and its 20 values.
fn expected(group: &str) -> (Vec<(String, u64)>, Vec<f64>) {
    (
        vec![
            (format!("{group}phony_dim_1"), 5),
            (format!("{group}phony_dim_2"), 4),
        ],
        (0..20).map(f64::from).collect(),
    )
}

#[test]
fn a_variable_beside_a_scale_named_phony_dim_0_reads_its_own_values() {
    let (dims, values) = offered(FLAT, "b");
    assert_eq!(values.len(), 20);
    assert_eq!((dims, values), expected(""));
}

#[test]
fn a_child_group_s_variable_beside_a_root_scale_named_phony_dim_0_reads_its_own_values() {
    // The axes are `g`'s own, as netCDF-C makes them (#2752).
    let (dims, values) = offered(IN_CHILD, "g/b");
    assert_eq!(values.len(), 20);
    assert_eq!((dims, values), expected("g/"));
}
