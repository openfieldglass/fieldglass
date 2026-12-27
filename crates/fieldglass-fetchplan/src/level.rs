//! The small level grammar that lets one stored request match on either
//! vocabulary.
//!
//! A request is stored as *(discipline, category, number, level type, value)*.
//! The parameter half is resolved by a
//! [`ParameterResolver`](crate::ParameterResolver); this is the level half. An
//! NCEP `.idx` renders a level as English — `2 m above ground`, `500 mb`,
//! `surface` — and an ECMWF `.index` as a `levtype` plus a `levelist` — `sfc`,
//! `pl` + `500`. Neither is the other's, so both are parsed into the same
//! [`LevelSpec`] and the query is written once.
//!
//! **What the grammar does not recognize is kept verbatim**, as
//! [`Surface::Named`], rather than dropped or guessed. There are around fifty
//! distinct level strings across the NCEP products, most of them named surfaces
//! with no value at all (`lowest level of the wet bulb zero`,
//! `PV=-1.5e-06 (Km^2/kg/s) surface`), and a grammar that tried to model each
//! one would be a worse copy of `wgrib2`'s own table. Naming them keeps the
//! string matchable and honest about not having been understood.

/// The surface a level sits on.
///
/// The modeled variants are the ones a stored request plausibly names. Anything
/// else is [`Self::Named`], which compares as the string the manifest wrote.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Surface {
    /// Ground or water surface.
    Surface,
    /// Mean sea level.
    MeanSeaLevel,
    /// An isobaric level, valued in hectopascals (`500 mb`, ECMWF `pl`).
    Isobaric,
    /// A pressure difference from the ground, in hectopascals
    /// (`30-0 mb above ground`).
    PressureAboveGround,
    /// A height above ground, in metres (`2 m above ground`).
    HeightAboveGround,
    /// A height above mean sea level, in metres.
    HeightAboveMeanSeaLevel,
    /// A depth below the land surface, in metres (`0-0.1 m below ground`,
    /// `0.5 m underground`).
    DepthBelowLand,
    /// A model soil level, numbered down from the surface (ECMWF `sol`; WMO
    /// Code Table 4.5 type 151). Not [`Self::DepthBelowLand`]: the value is
    /// the level's number, not a depth.
    SoilLevel,
    /// A model hybrid level (ECMWF `ml`).
    HybridLevel,
    /// A sigma level or layer.
    SigmaLevel,
    /// An isentropic (potential-temperature) level, in kelvin
    /// (`320 K isentropic level`, ECMWF `pt`; WMO Code Table 4.5 type 107).
    PotentialTemperature,
    /// The 0 °C isotherm, valued in degrees Celsius (`0C isotherm`; Code
    /// Table 4.5 type 4, which states no value of its own; eccodes'
    /// `isothermZero`).
    IsothermZero,
    /// An isothermal level, valued in kelvin (`263 K level`; Code Table 4.5
    /// type 20). Not [`Self::PotentialTemperature`]: wgrib2 writes that one
    /// `K isentropic level`, and HRRR publishes reflectivity at 263 K, which is
    /// a temperature and not a potential temperature (#1093).
    Isothermal,
    /// The whole atmosphere as one layer.
    EntireAtmosphere,
    /// Cloud top.
    CloudTop,
    /// Cloud base.
    CloudBase,
    /// Cloud ceiling.
    CloudCeiling,
    /// The tropopause.
    Tropopause,
    /// The level of maximum wind.
    MaxWind,
    /// Top of the atmosphere (nominal).
    TopOfAtmosphere,
    /// The planetary boundary layer.
    PlanetaryBoundaryLayer,
    /// Anything the grammar does not model, as the manifest wrote it.
    Named(String),
}

/// A level, parsed as far as the grammar goes.
///
/// `value` and `value2` are in the surface's own unit — hectopascals for
/// [`Surface::Isobaric`], metres for the height and depth surfaces, kelvin for
/// [`Surface::PotentialTemperature`] and [`Surface::Isothermal`]. A layer
/// between two bounds fills both, in the order the manifest wrote them
/// (`30-0 mb above ground` is `value = 30`, `value2 = 0`).
///
/// An unknown key is refused when one is read, for the reason [`Query`](crate::Query)
/// refuses one: a level inside a query with a misspelt `valeu` would otherwise
/// read as "no value stated", which matches every level on the surface.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub struct LevelSpec {
    /// Which surface.
    pub surface: Surface,
    /// The level's value, or the layer's first bound.
    #[cfg_attr(feature = "schema", schemars(with = "StatedOrNull"))]
    pub value: Option<f64>,
    /// The layer's second bound, when the level is a layer.
    #[cfg_attr(feature = "schema", schemars(with = "StatedOrNull"))]
    pub value2: Option<f64>,
}

/// How [`LevelSpec`]'s two values are described in the schema: a number or
/// `null`, with the key always present.
///
/// A level is both returned (inside an [`Expectation`](crate::Expectation)) and sent
/// (inside a [`Query`](crate::Query)), and one definition has to describe it
/// both ways. Returned, every key is there (#574), and that is the stricter of
/// the two, so it is the one stated: a host sending a level writes
/// `value: null` rather than leaving the key out. serde itself still reads a
/// missing key as `None`, so this narrows only what the declarations say.
///
/// `schemars(required)` is not the spelling: it makes the field required by
/// describing it as non-nullable, which would declare `value: number` and turn
/// every named surface into a lie.
#[cfg(feature = "schema")]
struct StatedOrNull;

#[cfg(feature = "schema")]
impl schemars::JsonSchema for StatedOrNull {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "StatedOrNull".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        <Option<f64> as schemars::JsonSchema>::json_schema(generator)
    }
}

impl LevelSpec {
    /// The level in words for a message, such as `2 m above ground` or
    /// `500 hPa`. Wording, not a format to parse back.
    #[doc(hidden)]
    #[must_use]
    pub fn words(&self) -> String {
        // Before the value, and after it, when there is one.
        let (before, after) = match &self.surface {
            // The surface is the value; a sidecar writes one anyway.
            Surface::IsothermZero => return "0 °C isotherm".to_string(),
            Surface::Isobaric => ("", "hPa"),
            Surface::PressureAboveGround => ("", "hPa above ground"),
            Surface::HeightAboveGround => ("", "m above ground"),
            Surface::HeightAboveMeanSeaLevel => ("", "m above mean sea level"),
            Surface::DepthBelowLand => ("", "m below ground"),
            Surface::PotentialTemperature => ("", "K isentropic level"),
            Surface::Isothermal => ("", "K isothermal level"),
            Surface::SoilLevel => ("soil level", ""),
            Surface::HybridLevel => ("hybrid level", ""),
            Surface::SigmaLevel => ("sigma level", ""),
            Surface::Surface => ("surface", ""),
            Surface::MeanSeaLevel => ("mean sea level", ""),
            Surface::EntireAtmosphere => ("entire atmosphere", ""),
            Surface::CloudTop => ("cloud top", ""),
            Surface::CloudBase => ("cloud base", ""),
            Surface::CloudCeiling => ("cloud ceiling", ""),
            Surface::Tropopause => ("tropopause", ""),
            Surface::MaxWind => ("maximum wind level", ""),
            Surface::TopOfAtmosphere => ("top of atmosphere", ""),
            Surface::PlanetaryBoundaryLayer => ("planetary boundary layer", ""),
            Surface::Named(name) => (name.as_str(), ""),
        };
        let value = match (self.value, self.value2) {
            (Some(first), Some(second)) => format!("{first} to {second}"),
            (Some(only), None) | (None, Some(only)) => only.to_string(),
            // No value to carry the unit: name the surface.
            (None, None) => {
                return match &self.surface {
                    Surface::Isobaric => "isobaric level",
                    Surface::PressureAboveGround => "pressure above ground",
                    Surface::HeightAboveGround => "height above ground",
                    Surface::HeightAboveMeanSeaLevel => "height above mean sea level",
                    Surface::DepthBelowLand => "depth below ground",
                    Surface::PotentialTemperature => "isentropic level",
                    Surface::Isothermal => "isothermal level",
                    _ => before,
                }
                .to_string();
            }
        };
        [before, &value, after]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// A named surface with no value.
    pub fn named(surface: Surface) -> Self {
        Self {
            surface,
            value: None,
            value2: None,
        }
    }

    /// A single-valued level.
    pub fn at(surface: Surface, value: f64) -> Self {
        Self {
            surface,
            value: Some(value),
            value2: None,
        }
    }

    /// A layer between two bounds.
    pub fn between(surface: Surface, value: f64, value2: f64) -> Self {
        Self {
            surface,
            value: Some(value),
            value2: Some(value2),
        }
    }

    /// Whether `self`, read as a **query**, is satisfied by `candidate`.
    ///
    /// Asymmetric on purpose. The surfaces must be equal, but a query that
    /// states no value matches every value on that surface — "any isobaric
    /// level" is a request a user makes and "the isobaric level whose value is
    /// unstated" is not. A query that *does* state one requires it exactly:
    /// both sides come from decimal text through the same parse, so there is no
    /// accumulated error for a tolerance to absorb, and a tolerance would let
    /// `1000 mb` match `1000.5 mb` on a product that carries both.
    pub fn matches(&self, candidate: &LevelSpec) -> bool {
        if self.surface != candidate.surface {
            return false;
        }
        let bound_ok = |want: Option<f64>, have: Option<f64>| match want {
            None => true,
            Some(w) => have == Some(w),
        };
        bound_ok(self.value, candidate.value) && bound_ok(self.value2, candidate.value2)
    }
}

/// Named surfaces, in the exact wording NCEP's `.idx` uses.
///
/// Lower-cased on both sides before lookup, so `0C isotherm` and `NC isotherm`
/// reach the numeric path while `Cloud Top` and `cloud top` reach this one.
const NAMED: &[(&str, Surface)] = &[
    ("surface", Surface::Surface),
    ("mean sea level", Surface::MeanSeaLevel),
    ("entire atmosphere", Surface::EntireAtmosphere),
    // wgrib2 writes the long form on the products that inherited GRIB1's
    // level 200; both mean the same surface and a query must not have to know
    // which product it is reading.
    (
        "entire atmosphere (considered as a single layer)",
        Surface::EntireAtmosphere,
    ),
    ("cloud top", Surface::CloudTop),
    ("cloud base", Surface::CloudBase),
    ("cloud ceiling", Surface::CloudCeiling),
    ("tropopause", Surface::Tropopause),
    ("max wind", Surface::MaxWind),
    ("top of atmosphere", Surface::TopOfAtmosphere),
    ("planetary boundary layer", Surface::PlanetaryBoundaryLayer),
];

/// Unit phrases that follow a number, longest first.
///
/// Order is load-bearing: `m above mean sea level` has to be tried before
/// `m above ground` would ever be reached, and `mb above ground` before `mb`,
/// or a prefix would win and put the level on the wrong surface.
const UNITS: &[(&str, Surface)] = &[
    ("mb above ground", Surface::PressureAboveGround),
    ("m above mean sea level", Surface::HeightAboveMeanSeaLevel),
    ("m above ground", Surface::HeightAboveGround),
    ("m below ground", Surface::DepthBelowLand),
    ("m underground", Surface::DepthBelowLand),
    ("hybrid level", Surface::HybridLevel),
    ("hybrid layer", Surface::HybridLevel),
    ("sigma level", Surface::SigmaLevel),
    ("sigma layer", Surface::SigmaLevel),
    // wgrib2's `Level.c` spells type 107 `%g K isentropic level` (and its
    // layer `%g-%g K isentropic layer`) and type 20 `%g K level`, so the
    // short phrase is the isothermal one.
    ("k isentropic level", Surface::PotentialTemperature),
    ("k isentropic layer", Surface::PotentialTemperature),
    ("k level", Surface::Isothermal),
    ("c isotherm", Surface::IsothermZero),
    ("mb", Surface::Isobaric),
];

/// Parse a level string as an NCEP `.idx` renders it.
///
/// Never fails: an unrecognized string becomes [`Surface::Named`] carrying the
/// input verbatim, so nothing is lost and the string still matches a query
/// written against the same text.
pub fn parse_ncep_level(raw: &str) -> LevelSpec {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();

    if let Some((_, surface)) = NAMED.iter().find(|(name, _)| *name == lower) {
        return LevelSpec::named(surface.clone());
    }

    // A number, or a `a-b` pair, then a unit phrase. `0C isotherm` has no space
    // between the number and the unit, so the split is by where the number
    // stops rather than by whitespace.
    let (first, rest) = match split_number(&lower) {
        Some(pair) => pair,
        None => return LevelSpec::named(Surface::Named(trimmed.to_string())),
    };
    let (second, rest) = match rest.strip_prefix('-').and_then(split_number) {
        Some((v, r)) => (Some(v), r),
        None => (None, rest),
    };

    let unit = rest.trim_start();
    let Some((_, surface)) = UNITS.iter().find(|(name, _)| *name == unit) else {
        return LevelSpec::named(Surface::Named(trimmed.to_string()));
    };
    LevelSpec {
        surface: surface.clone(),
        value: Some(first),
        value2: second,
    }
}

/// Map an ECMWF `levtype` / `levelist` pair onto the same vocabulary.
///
/// `levelist` is absent for the single-level types, which is why it is an
/// `Option` rather than an empty string: `sfc` with no list is a surface, and
/// `pl` with no list is a request this crate cannot place and keeps named.
pub fn parse_ecmwf_level(levtype: &str, levelist: Option<&str>) -> LevelSpec {
    let value = levelist.and_then(|s| s.trim().parse::<f64>().ok());
    let surface = match levtype.trim().to_ascii_lowercase().as_str() {
        "sfc" => Surface::Surface,
        "pl" => Surface::Isobaric,
        "ml" => Surface::HybridLevel,
        "pt" => Surface::PotentialTemperature,
        "sol" => Surface::SoilLevel,
        // `pv` (potential vorticity) and anything newer keep their own tag, in
        // ECMWF's spelling, rather than being folded into a surface that means
        // something else.
        other => Surface::Named(other.to_string()),
    };
    // A `levelist` on a surface that takes no value would be a contradiction in
    // the sidecar; the surface wins and the value is dropped, because
    // `sfc` + `0` is how ECMWF writes "surface" and not "surface at zero".
    let value = match surface {
        Surface::Surface => None,
        _ => value,
    };
    LevelSpec {
        surface,
        value,
        value2: None,
    }
}

/// Split a leading decimal number off `s`, returning it and the rest.
///
/// Deliberately does **not** accept a leading `-`: the layer forms are written
/// `a-b`, so a minus can only ever be the separator, and accepting it here
/// would make `30-0 mb above ground` parse as the single value `30` followed by
/// the unit `0 mb above ground`.
fn split_number(s: &str) -> Option<(f64, &str)> {
    let end = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    let value = s[..end].parse::<f64>().ok()?;
    Some((value, &s[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A level a refusal quotes reads in words with its unit, not as the Rust
    /// struct.
    #[test]
    fn a_level_reads_in_words() {
        let cases = [
            (
                LevelSpec::at(Surface::HeightAboveGround, 2.0),
                "2 m above ground",
            ),
            (LevelSpec::at(Surface::Isobaric, 500.0), "500 hPa"),
            (
                LevelSpec::between(Surface::PressureAboveGround, 30.0, 0.0),
                "30 to 0 hPa above ground",
            ),
            (
                LevelSpec::at(Surface::Isothermal, 263.0),
                "263 K isothermal level",
            ),
            (LevelSpec::at(Surface::IsothermZero, 0.0), "0 °C isotherm"),
            (LevelSpec::at(Surface::HybridLevel, 1.0), "hybrid level 1"),
            (LevelSpec::named(Surface::Isobaric), "isobaric level"),
            (LevelSpec::named(Surface::MeanSeaLevel), "mean sea level"),
            (
                LevelSpec::named(Surface::Named("low cloud layer".into())),
                "low cloud layer",
            ),
        ];
        for (level, words) in cases {
            assert_eq!(level.words(), words);
        }
    }

    /// The single-valued families, from strings taken verbatim out of the
    /// committed NCEP sidecars.
    #[test]
    fn the_numeric_families_parse_to_a_surface_and_a_value() {
        assert_eq!(
            parse_ncep_level("2 m above ground"),
            LevelSpec::at(Surface::HeightAboveGround, 2.0)
        );
        assert_eq!(
            parse_ncep_level("500 mb"),
            LevelSpec::at(Surface::Isobaric, 500.0)
        );
        assert_eq!(
            parse_ncep_level("1 hybrid level"),
            LevelSpec::at(Surface::HybridLevel, 1.0)
        );
        assert_eq!(
            parse_ncep_level("0.995 sigma level"),
            LevelSpec::at(Surface::SigmaLevel, 0.995)
        );
        // No space between the number and the unit.
        assert_eq!(
            parse_ncep_level("0C isotherm"),
            LevelSpec::at(Surface::IsothermZero, 0.0)
        );
        // Type 20, a temperature: `hrrr_conus_wrfsfc.idx` carries `REFD:263 K level`.
        assert_eq!(
            parse_ncep_level("263 K level"),
            LevelSpec::at(Surface::Isothermal, 263.0)
        );
        // Type 107, a potential temperature, as wgrib2 spells it.
        assert_eq!(
            parse_ncep_level("320 K isentropic level"),
            LevelSpec::at(Surface::PotentialTemperature, 320.0)
        );
        assert_eq!(
            parse_ncep_level("320 K isentropic level"),
            parse_ecmwf_level("pt", Some("320"))
        );
    }

    /// A layer fills both bounds, in the order written.
    #[test]
    fn a_layer_keeps_both_bounds_in_order() {
        assert_eq!(
            parse_ncep_level("30-0 mb above ground"),
            LevelSpec::between(Surface::PressureAboveGround, 30.0, 0.0)
        );
        assert_eq!(
            parse_ncep_level("0-0.1 m below ground"),
            LevelSpec::between(Surface::DepthBelowLand, 0.0, 0.1)
        );
        assert_eq!(
            parse_ncep_level("6000-0 m above ground"),
            LevelSpec::between(Surface::HeightAboveGround, 6000.0, 0.0)
        );
    }

    /// `mb above ground` is a pressure *difference* from the ground, not an
    /// isobaric level. The longest-first unit order is what keeps them apart,
    /// and getting it wrong would put a boundary-layer field on the 30 hPa
    /// surface.
    #[test]
    fn a_pressure_layer_above_ground_is_not_isobaric() {
        let boundary = parse_ncep_level("30-0 mb above ground");
        assert_eq!(boundary.surface, Surface::PressureAboveGround);
        assert_ne!(boundary.surface, Surface::Isobaric);
        // …and the same holds for `m above mean sea level` against
        // `m above ground`.
        assert_eq!(
            parse_ncep_level("1000 m above mean sea level").surface,
            Surface::HeightAboveMeanSeaLevel
        );
    }

    /// Both spellings of the whole-column surface reach the same variant, so a
    /// query written against one product matches the other.
    #[test]
    fn the_two_spellings_of_entire_atmosphere_agree() {
        assert_eq!(
            parse_ncep_level("entire atmosphere"),
            parse_ncep_level("entire atmosphere (considered as a single layer)")
        );
    }

    /// Everything the grammar does not model survives verbatim, so it is still
    /// matchable and still says what the file said.
    #[test]
    fn an_unmodeled_level_is_kept_word_for_word() {
        for raw in [
            "PV=-1.5e-06 (Km^2/kg/s) surface",
            "lowest level of the wet bulb zero",
            "surface - 1372 m above ground",
            "reserved",
            "10 in sequence",
        ] {
            assert_eq!(
                parse_ncep_level(raw),
                LevelSpec::named(Surface::Named(raw.to_string())),
                "{raw}"
            );
        }
    }

    /// The ECMWF vocabulary lands on the same surfaces, which is the whole
    /// point: one stored request, two sidecar dialects.
    #[test]
    fn the_two_dialects_meet_on_one_surface() {
        assert_eq!(
            parse_ecmwf_level("pl", Some("500")),
            parse_ncep_level("500 mb")
        );
        assert_eq!(parse_ecmwf_level("sfc", None), parse_ncep_level("surface"));
        assert_eq!(
            parse_ecmwf_level("ml", Some("137")),
            parse_ncep_level("137 hybrid level")
        );
    }

    /// `sol` is a soil level by its number, not a depth: `sol 3` is the
    /// third level down, whatever its thickness (#1116).
    #[test]
    fn an_ecmwf_soil_level_is_numbered() {
        assert_eq!(
            parse_ecmwf_level("sol", Some("3")),
            LevelSpec::at(Surface::SoilLevel, 3.0)
        );
        assert_ne!(
            parse_ecmwf_level("sol", Some("1")),
            parse_ecmwf_level("sol", Some("3"))
        );
    }

    /// `sfc` carries no value even when the sidecar writes one.
    #[test]
    fn a_surface_levelist_does_not_become_a_value() {
        assert_eq!(
            parse_ecmwf_level("sfc", Some("0")),
            LevelSpec::named(Surface::Surface)
        );
    }

    /// A query that names only the surface matches every value on it; one that
    /// names a value does not match a different value. The asymmetry is the
    /// feature.
    #[test]
    fn a_valueless_query_matches_any_value_on_the_surface() {
        let any_isobaric = LevelSpec::named(Surface::Isobaric);
        assert!(any_isobaric.matches(&parse_ncep_level("500 mb")));
        assert!(any_isobaric.matches(&parse_ncep_level("850 mb")));
        assert!(!any_isobaric.matches(&parse_ncep_level("2 m above ground")));

        let five_hundred = LevelSpec::at(Surface::Isobaric, 500.0);
        assert!(five_hundred.matches(&parse_ncep_level("500 mb")));
        assert!(!five_hundred.matches(&parse_ncep_level("850 mb")));
        // …and a query naming a value is not matched by a level that has none.
        assert!(!five_hundred.matches(&LevelSpec::named(Surface::Isobaric)));
    }

    /// A layer query is not satisfied by a single level on the same surface,
    /// which is what would happen if the second bound were ignored.
    #[test]
    fn a_layer_query_is_not_matched_by_a_single_level() {
        let layer = LevelSpec::between(Surface::HeightAboveGround, 6000.0, 0.0);
        assert!(!layer.matches(&parse_ncep_level("6000 m above ground")));
        assert!(layer.matches(&parse_ncep_level("6000-0 m above ground")));
    }
}
