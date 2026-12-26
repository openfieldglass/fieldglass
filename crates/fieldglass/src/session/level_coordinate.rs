//! [`MessageInfo::level_coordinate`](crate::MessageInfo::level_coordinate):
//! a GRIB message's level as one number on a vertical coordinate (#2565).
//!
//! A host that ranks levels by nearness, as the extension's Vectors row does
//! (#2251), needs to know which level types measure the same thing and in
//! which unit. That is Code Table 3 and Code Table 4.5, which the format
//! crates hold. This reads them there, so a host keeps no copy.

use crate::api::LevelCoordinate;

/// The level of a GRIB1 message as [`LevelCoordinate`] places it, from Code
/// Table 3 as it applies at the message's center.
///
/// The ground (1) and mean sea level (102) are [`LevelCoordinate::Ground`].
/// A type that states one value is placed by
/// [`fieldglass_grib1::level_numbers`], in the unit
/// [`fieldglass_grib1::level_unit`] names: an isobaric level when the type is
/// 100 (hPa) or its table row states pascals, which is 126 at NCEP and 210 at
/// every other center; a height above the ground for 105 (m) and 125 (cm);
/// any other as it reads. `None` for a layer, a value coded missing and a
/// type that takes no value.
#[cfg(feature = "grib1")]
pub(super) fn grib1(pds: &fieldglass_grib1::ProductDefinition) -> Option<LevelCoordinate> {
    let (code, centre) = (pds.level_type, pds.originating_centre);
    if matches!(code, 1 | 102) {
        return Some(LevelCoordinate::Ground);
    }
    // A layer has a bottom: no one number places it.
    let (value, None) = fieldglass_grib1::level_numbers(pds)? else {
        return None;
    };
    let unit = fieldglass_grib1::level_unit(code, centre);
    Some(match (code, unit) {
        (100, Some("hPa")) => LevelCoordinate::Pressure {
            pascals: value * 100.0,
        },
        (_, Some("Pa")) => LevelCoordinate::Pressure { pascals: value },
        (105, Some("m")) => LevelCoordinate::HeightAboveGround { meters: value },
        (125, Some("cm")) => LevelCoordinate::HeightAboveGround {
            meters: value / 100.0,
        },
        _ => LevelCoordinate::Other {
            level_type: code,
            value,
        },
    })
}

/// The level of a GRIB2 message as [`LevelCoordinate`] places it, from its
/// first fixed surface.
///
/// A second surface makes a layer, which is `None`, unless it is coded
/// missing (255) or is of the first surface's type with its value coded
/// missing, which leaves a single level (#2500). A surface that names a place ([`fieldglass_grib2::is_named_surface`])
/// has no value: the ground (1) and mean sea level (101) are
/// [`LevelCoordinate::Ground`], and any other is `None`. Otherwise the value
/// is `scaled_value × 10^-scale_factor`, correctly rounded: an isobaric
/// surface (100) in pascals, a height above the ground (103) in meters, any
/// other in the unit Code Table 4.5 states. `None` when the first surface or
/// its value is coded missing.
#[cfg(feature = "grib2")]
pub(super) fn grib2(common: &fieldglass_grib2::HorizontalProductCommon) -> Option<LevelCoordinate> {
    let (first, second) = (&common.first_surface, &common.second_surface);
    if first.is_missing() {
        return None;
    }
    let bottom_unknown = second.surface_type == first.surface_type
        && !fieldglass_grib2::is_named_surface(second.surface_type)
        && (second.scale_factor.is_none() || second.scaled_value.is_none());
    if !second.is_missing() && !bottom_unknown {
        return None;
    }
    if fieldglass_grib2::is_named_surface(first.surface_type) {
        return matches!(first.surface_type, 1 | 101).then_some(LevelCoordinate::Ground);
    }
    let value = decimal(first.scaled_value?, i32::from(first.scale_factor?))?;
    Some(match first.surface_type {
        100 => LevelCoordinate::Pressure { pascals: value },
        103 => LevelCoordinate::HeightAboveGround { meters: value },
        level_type => LevelCoordinate::Other { level_type, value },
    })
}

/// `value × 10^-scale`, correctly rounded: written as decimal text and read,
/// so 9950 with scale 4 is the number `0.995`, as a group's level numbers
/// are read.
#[cfg(feature = "grib2")]
fn decimal(value: i64, scale: i32) -> Option<f64> {
    format!("{value}e{}", -scale).parse().ok()
}
