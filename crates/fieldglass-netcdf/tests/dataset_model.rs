//! The dataset view is `fieldglass-core`'s array model (#684): what each
//! backing reads a file into, checked against the files themselves rather than
//! against how the view happens to be built.

use fieldglass_netcdf::array::{AttributeValue, ElementType};
use fieldglass_netcdf::{DatasetView, NcType, NetcdfReader};

const ERSST: &[u8] = include_bytes!("fixtures/ersst_v5_187001_cdf1.nc");
const GROUPED: &[u8] = include_bytes!("fixtures/netcdf4_grouped.nc");
const GOES: &[u8] = include_bytes!("fixtures/goes16_abi_cmip.nc");

fn view(bytes: &[u8]) -> DatasetView {
    NetcdfReader::from_bytes(bytes.to_vec())
        .expect("the fixture parses")
        .view()
        .expect("the fixture has a view")
}

/// Looking an array up by name finds what listing the tree finds, on every
/// fixture — including the nested NetCDF-4 groups, which are where a descent by
/// path segment can go wrong.
///
/// `Group::array_qualified` descends where `arrays_qualified` builds the whole
/// list, and they have to agree exactly or a cheap lookup is a wrong lookup
/// (#709). A NetCDF root group is *unnamed*, and `walk` contributes no path
/// segment for one — so the descent must not either, which is the case this
/// fixture set exercises and a synthetic tree would not.
///
/// Equality by address, not by value: two variables can describe the same shape,
/// type and attributes, and a descent landing on the wrong one would compare
/// equal.
#[test]
fn array_lookup_agrees_with_listing_on_every_fixture() {
    use fieldglass_netcdf::array::ArraySource;

    let mut checked = 0usize;
    for (name, bytes) in [("ersst", ERSST), ("grouped", GROUPED), ("goes", GOES)] {
        let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("parses");
        let arrays = fieldglass_netcdf::NetcdfArrays::open(reader).expect("a view");
        let group = arrays.group();
        let listed = group.arrays_qualified();
        assert!(!listed.is_empty(), "{name} lists no arrays");
        for (qualified, array) in &listed {
            let found = group.array_qualified(qualified).unwrap_or_else(|| {
                panic!("{name}: listing spells {qualified:?}, lookup misses it")
            });
            assert!(
                std::ptr::eq(found, *array),
                "{name}: {qualified:?} resolved to a different array than the listing names"
            );
            // And the seam's own accessor, which is what `read_region_physical`
            // calls, agrees with both.
            assert!(
                std::ptr::eq(arrays.array(qualified).expect("through the trait"), *array),
                "{name}: ArraySource::array disagrees for {qualified:?}"
            );
            checked += 1;
        }
        assert!(group.array_qualified("no/such/array").is_none(), "{name}");
    }
    assert!(checked > 10, "only {checked} names compared");
}

/// A classic file of `n` float variables `v0`, `v1`, ... on one dimension,
/// listed in reverse so their names do not run in the file's order.
fn many_variables(n: usize) -> Vec<u8> {
    fn word(b: &mut Vec<u8>, v: usize) {
        b.extend_from_slice(&u32::try_from(v).expect("small").to_be_bytes());
    }
    fn name(b: &mut Vec<u8>, name: &str) {
        word(b, name.len());
        b.extend_from_slice(name.as_bytes());
        while !b.len().is_multiple_of(4) {
            b.push(0);
        }
    }
    let mut b = b"CDF\x01".to_vec();
    word(&mut b, 0); // numrecs
    word(&mut b, 0x0A); // NC_DIMENSION
    word(&mut b, 1);
    name(&mut b, "x");
    word(&mut b, 1);
    word(&mut b, 0); // global attributes ABSENT
    word(&mut b, 0);
    word(&mut b, 0x0B); // NC_VARIABLE
    word(&mut b, n);
    let mut begins = Vec::new();
    for i in (0..n).rev() {
        name(&mut b, &format!("v{i}"));
        word(&mut b, 1);
        word(&mut b, 0);
        word(&mut b, 0); // attributes ABSENT
        word(&mut b, 0);
        word(&mut b, 5); // NC_FLOAT
        word(&mut b, 4); // vsize
        begins.push(b.len());
        word(&mut b, 0);
    }
    for at in begins {
        let begin = u32::try_from(b.len()).expect("small").to_be_bytes();
        b[at..at + 4].copy_from_slice(&begin);
        b.extend_from_slice(&[0; 4]);
    }
    b
}

/// A file of enough variables that `NetcdfArrays` answers from its index
/// (#2495) finds what the descent finds, by address, for every name and
/// for names it does not hold, asked more than once each.
#[test]
fn an_indexed_lookup_agrees_with_the_descent() {
    use fieldglass_netcdf::array::ArraySource;

    let n = 2 * fieldglass_core::ArrayIndex::BUILT_FROM;
    let reader = NetcdfReader::from_bytes(many_variables(n)).expect("parses");
    let arrays = fieldglass_netcdf::NetcdfArrays::open(reader).expect("a view");
    let group = arrays.group();
    assert_eq!(group.arrays.len(), n);
    let mut names: Vec<String> = group.arrays.iter().map(|a| a.name.clone()).collect();
    names.extend(["", "v", "v00", "v1000", "x"].map(String::from));
    for _ in 0..2 {
        for name in &names {
            let want = group.array_qualified(name).map(std::ptr::from_ref);
            assert_eq!(arrays.array(name).map(std::ptr::from_ref), want, "{name:?}");
        }
    }
}

/// The group a host walks names exactly what the view holds, on both backings
/// and through a nested NetCDF-4 group.
#[test]
fn the_group_holds_every_name_the_view_does() {
    for (label, bytes) in [("classic", ERSST), ("grouped", GROUPED), ("goes", GOES)] {
        let view = view(bytes);
        let group = view.group();

        let arrays: Vec<String> = group
            .arrays_qualified()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        let vars: Vec<String> = view.vars.iter().map(|v| v.name().to_string()).collect();
        assert_eq!(arrays, vars, "{label}: arrays");
        assert!(!arrays.is_empty(), "{label}: the fixture has variables");

        let dimensions: Vec<(String, u64)> = group
            .dimensions_qualified()
            .into_iter()
            .map(|(name, d)| (name, d.length))
            .collect();
        let dims: Vec<(String, u64)> = view
            .dims
            .iter()
            .map(|d| (d.name.clone(), d.length))
            .collect();
        assert_eq!(dimensions, dims, "{label}: dimensions");

        assert_eq!(group.attributes, view.global_attrs, "{label}: attributes");
    }
    // Not vacuous: the grouped fixture really does nest.
    assert!(
        view(GROUPED).vars.iter().any(|v| v.name().contains('/')),
        "netcdf4_grouped.nc has a variable in a nested group"
    );
}

/// Text stays text and numbers stay numbers, as the file typed them: a
/// classic global of each kind, and an HDF5 attribute with more than one
/// element.
#[test]
fn attributes_keep_the_type_the_file_gave_them() {
    let ersst = view(ERSST);
    let global = |name: &str| {
        ersst
            .global_attrs
            .iter()
            .find(|a| a.name == name)
            .map(|a| &a.value)
            .unwrap_or_else(|| panic!("ERSST carries {name}"))
    };
    assert_eq!(
        global("title"),
        &AttributeValue::Text("NOAA ERSSTv5 (in situ only)".to_string())
    );
    assert_eq!(
        global("geospatial_lat_min"),
        &AttributeValue::Numbers(vec![-89.0])
    );

    let sst = ersst.vars.iter().find(|v| v.name() == "sst").expect("sst");
    assert_eq!(sst.array.element_type, ElementType::Float(32));
    assert_eq!(sst.nc_type(), Some(NcType::Float));

    let goes = view(GOES);
    let cmi = goes.vars.iter().find(|v| v.name() == "CMI").expect("CMI");
    assert_eq!(
        cmi.attribute("valid_range"),
        Some(&AttributeValue::Numbers(vec![0.0, 4095.0]))
    );
}
