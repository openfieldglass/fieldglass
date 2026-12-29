//! A CF trajectory file, `lat(trajectory, obs)` and `lon(trajectory, obs)`,
//! is placed as a lookup grid, and its rows are separate tracks (#2650
//! review). Along a track the nearest center is the next point, which is an
//! array neighbor, but the array neighbor across the rows is another
//! drifter hundreds of kilometers away. Measured as a grid cell, that made
//! the cutoff thousands of kilometers and painted the whole window. The
//! middle of a quad spanning two tracks lies nearer other points of them,
//! so the tracks are not measured as cells, and each is drawn along its own
//! points only.
//!
//! The file is a classic (CDF-1) one written here: 20 drifters of 150 points
//! each, 5 km apart along tracks that start at different places and head
//! different ways. It is opened through `Session`, decoded with
//! `decode_slice`, and drawn with `render::project`.

#![cfg(all(feature = "netcdf", feature = "render"))]

use fieldglass::{
    DecodeOptions, GridGeometry, Projection, RenderOptions, Resampling, Selection, Session,
};

const TRACKS: u32 = 20;
const POINTS: u32 = 150;

fn be32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn padded(out: &mut Vec<u8>, bytes: &[u8]) {
    be32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
    out.resize(out.len().next_multiple_of(4), 0);
}

const NC_CHAR: u32 = 2;
const NC_FLOAT: u32 = 5;
const NC_DIMENSION: u32 = 0x0A;
const NC_VARIABLE: u32 = 0x0B;
const NC_ATTRIBUTE: u32 = 0x0C;

/// One text attribute list: `(name, value)` pairs.
fn attributes(h: &mut Vec<u8>, attrs: &[(&str, &str)]) {
    if attrs.is_empty() {
        h.extend_from_slice(&[0; 8]);
        return;
    }
    be32(h, NC_ATTRIBUTE);
    be32(h, attrs.len() as u32);
    for (name, text) in attrs {
        padded(h, name.as_bytes());
        be32(h, NC_CHAR);
        padded(h, text.as_bytes());
    }
}

/// A variable: its name, its text attributes and its values.
type Var<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a [f32]);

/// The drifters' positions, track by track: `(lats, lons)` in degrees.
fn tracks() -> (Vec<f32>, Vec<f32>) {
    let (mut lats, mut lons) = (Vec::new(), Vec::new());
    for k in 0..TRACKS {
        let k = f64::from(k);
        // Starts spread over 20°S..20°N and 140°E..180°E, headings 37° apart.
        let (lat0, lon0) = (-20.0 + (k * 13.0) % 40.0, 140.0 + (k * 7.0) % 40.0);
        let heading = (k * 37.0).to_radians();
        for t in 0..POINTS {
            // 5 km a step, about 0.045° of arc, with a slow turn.
            let s = f64::from(t) * 0.045;
            let turn = heading + f64::from(t) * 0.004;
            let lat = lat0 + s * turn.cos();
            let lon = lon0 + s * turn.sin() / lat0.to_radians().cos();
            lats.push(lat as f32);
            lons.push(lon as f32);
        }
    }
    (lats, lons)
}

/// A classic file of `lat`, `lon` and `v` on `(trajectory, obs)`, with
/// `featureType = "trajectory"`.
fn trajectory_file() -> Vec<u8> {
    let (lats, lons) = tracks();
    let values: Vec<f32> = (0..lats.len()).map(|k| k as f32).collect();
    let vars: [Var<'_>; 3] = [
        ("lat", &[("units", "degrees_north")], &lats),
        ("lon", &[("units", "degrees_east")], &lons),
        ("v", &[("coordinates", "lat lon")], &values),
    ];
    let vsize = TRACKS * POINTS * 4;
    let header = |begins: &[u32]| {
        let mut h = b"CDF\x01".to_vec();
        be32(&mut h, 0);
        be32(&mut h, NC_DIMENSION);
        be32(&mut h, 2);
        for (dim, len) in [("trajectory", TRACKS), ("obs", POINTS)] {
            padded(&mut h, dim.as_bytes());
            be32(&mut h, len);
        }
        attributes(
            &mut h,
            &[("featureType", "trajectory"), ("Conventions", "CF-1.8")],
        );
        be32(&mut h, NC_VARIABLE);
        be32(&mut h, vars.len() as u32);
        for ((name, attrs, _), begin) in vars.iter().zip(begins) {
            padded(&mut h, name.as_bytes());
            be32(&mut h, 2);
            be32(&mut h, 0);
            be32(&mut h, 1);
            attributes(&mut h, attrs);
            be32(&mut h, NC_FLOAT);
            be32(&mut h, vsize);
            be32(&mut h, *begin);
        }
        h
    };
    let start = header(&[0; 3]).len() as u32;
    let mut file = header(&[start, start + vsize, start + 2 * vsize]);
    for (_, _, data) in &vars {
        for value in data.iter() {
            file.extend_from_slice(&value.to_be_bytes());
        }
    }
    file
}

#[test]
fn a_trajectory_file_is_drawn_along_its_tracks_only() {
    let session = Session::open(trajectory_file()).expect("the file opens");
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    let field = session
        .decode_slice(v.index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("v decodes");
    let GridGeometry::Lookup(index) = &field.georef.geometry else {
        panic!("placed by a lookup: {:?}", field.georef.label);
    };
    // The cutoff of the tracks' own 5 km spacing, twice it: about 10 km,
    // where measuring a quad across two tracks made it thousands.
    let km = 2.0 * (index.max_chord() / 2.0).asin() * 6_371.0;
    assert!(km > 5.0 && km < 15.0, "cutoff {km} km");
    let cells: Vec<Option<f64>> = (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect();
    let options = RenderOptions::new(Projection::Equirectangular, Resampling::Nearest);
    let drawn = fieldglass::render::project(&field.source(), &cells, &options).expect("draws");
    let opaque = drawn.mask.iter().filter(|&&m| m == 1).count();
    let share = opaque as f64 / drawn.mask.len() as f64;
    assert!(
        opaque > 0 && share < 0.1,
        "{opaque} of {} pixels",
        drawn.mask.len()
    );
}
