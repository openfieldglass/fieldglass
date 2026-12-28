//! The same matrix-of-values field, encoded in both GRIB editions, decodes
//! identically through the two independent readers.
//!
//! A cross-edition check on the shared matrix reshape, and the closest thing to
//! an oracle for a variant eccodes crashes on in its own layout and misreads
//! in WMO's (#2611).
//!
//! It lived in `fieldglass-napi` until #726, which was the wrong home: it tests
//! two decoders against each other and has nothing to do with a host. A crate
//! that reaches both decoders is where it belongs, and a host that no longer
//! names either decoder in its manifest could not keep it anyway.

#[test]
fn grib1_and_grib2_matrix_decodes_agree() {
    // 16×31, NR=1/NC=2, all present, value k % 256.
    let g1 = fieldglass_grib1::Grib1Reader::from_bytes(
        include_bytes!("../../fieldglass-grib1/tests/fixtures/hand_matrix_of_values.grib1")
            .to_vec(),
    )
    .expect("grib1 parse");
    let g2 = fieldglass_grib2::Grib2Reader::from_bytes(
        include_bytes!("../../fieldglass-grib2/tests/fixtures/matrix_reshape_16x31.grib2").to_vec(),
    )
    .expect("grib2 parse");
    let f1 = g1.decode_matrix_message(0).expect("grib1 matrix decode");
    let f2 = g2.decode_matrix_message(0).expect("grib2 matrix decode");
    assert_eq!((f1.ni, f1.nj, f1.nr, f1.nc), (f2.ni, f2.nj, f2.nr, f2.nc));
    assert_eq!(
        f1.values, f2.values,
        "GRIB1 and GRIB2 matrix decodes of the same field agree"
    );
}

/// The same two fixtures with 0 bits per value and a reference value of 2.5:
/// both editions read a constant field, as every simple packing does, and the
/// secondary bitmaps still say which cells hold it (#2155). Both refused it
/// as damage.
#[test]
fn grib1_and_grib2_read_a_zero_bit_matrix_as_the_same_constant_field() {
    let mut g1 =
        include_bytes!("../../fieldglass-grib1/tests/fixtures/hand_matrix_of_values.grib1")
            .to_vec();
    let bds = fieldglass_grib1::Grib1Reader::from_bytes(g1.clone())
        .expect("grib1 parse")
        .messages()[0]
        .bds_range()
        .start as usize;
    g1[bds + 6..bds + 10].copy_from_slice(&[0x41, 0x28, 0x00, 0x00]); // IBM 2.5
    g1[bds + 10] = 0; // bits per value

    let mut g2 =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/matrix_reshape_16x31.grib2").to_vec();
    let mut drs = 16;
    while g2[drs + 4] != 5 {
        drs += u32::from_be_bytes(g2[drs..drs + 4].try_into().unwrap()) as usize;
    }
    g2[drs + 11..drs + 15].copy_from_slice(&2.5f32.to_be_bytes()); // R, octets 12-15
    g2[drs + 19] = 0; // bits per value, octet 20

    let f1 = fieldglass_grib1::Grib1Reader::from_bytes(g1)
        .expect("grib1 parse")
        .decode_matrix_message(0)
        .expect("grib1 reads a constant field");
    let f2 = fieldglass_grib2::Grib2Reader::from_bytes(g2)
        .expect("grib2 parse")
        .decode_matrix_message(0)
        .expect("grib2 reads a constant field");
    assert_eq!(f1.values, f2.values, "the editions agree");
    assert!(
        f1.values.iter().flatten().all(|&v| v == 2.5),
        "every coded cell is the reference"
    );
    assert!(
        f1.values.iter().any(Option::is_some),
        "some cells are coded"
    );
}
