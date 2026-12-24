//! The palette a field is drawn with when the user has chosen none (#1972).
//!
//! Viridis over the data's own range suits most fields and misleads two kinds:
//!
//! - **A difference** (A − B or B − A, a Compare map). Its zero means "no
//!   change", and viridis over the data's range gives zero no color of its
//!   own: equal changes up and down don't look opposite. It is drawn with
//!   cmocean's diverging `balance`, over a range symmetric about 0 (±the
//!   largest absolute value), so 0 takes the map's neutral middle.
//! - **A direction**, such as the direction a wind blows from. On a ramp, 359°
//!   and 1° sit at opposite ends. It is drawn with cmocean's cyclic `phase`
//!   over 0–360°, or over the variable's declared valid range when that is
//!   one turn (−180 to 180), whose two ends are one color. Which fields are
//!   directions is [`fieldglass_core::direction`]'s rule: degree units, and a
//!   CF `standard_name`, or a `long_name` when there is none, or a GRIB
//!   parameter name with the word `direction`. A CF `standard_name` of
//!   `unknown`, as older cfgrib output writes, counts as none.
//!
//!   A statistic of a direction keeps the direction's units and name, and
//!   most are not a bearing: a spread, a standard deviation, a sum or a
//!   difference of bearings is a number of degrees, and 359 of it is not
//!   next to 1. So a field is a direction only when what was done to make it
//!   is on a short list of statistics that are still a value of the
//!   parameter (a mean, maximum, minimum, median or mode). For a GRIB2
//!   message that is every statistical process (Code Table 4.10) one of 0, 2,
//!   3, 13 or 101, a derived forecast (Code Table 4.7) that is absent or one
//!   of 0, 1, 6, 8 or 9, and a product template that is not a probability
//!   (4.5, 4.9). Any other code, an unknown one included, is not a bearing.
//!   For GRIB1 it is a time range (ON388 Table 5) other than an accumulation
//!   (4, 114, 116, 124), an average of accumulations (128, 129, 137, 139),
//!   a difference (5), a variance or covariance (118), a standard deviation
//!   (119, 125, 135, 136) or an RMS difference (134). The averages (3, 6, 7,
//!   51, 113, 115, 117, 123, 130 to 133, 138, 140) and the codes Table 5
//!   does not list stay directions. For a NetCDF or Zarr variable it is a
//!   `cell_methods` whose every method is on
//!   [`BEARING_CELL_METHODS`](fieldglass_core::direction::BEARING_CELL_METHODS).
//!
//!   Two statistics are not read, and stay directions when their name and
//!   units say so: a GRIB1 ensemble product coded only in the PDS extension
//!   (NCEP's ensemble identification, ECMWF's local `es` spread), which the
//!   fingerprint carries as octets it does not parse; and a GRIB message
//!   read through a kerchunk reference as a Zarr variable, which has neither
//!   a fingerprint nor `cell_methods`.
//!
//! Every other field has no default of its own and is drawn as before. A
//! combine other than a difference (a sum, a mean, a ratio) has none either,
//! even of two directions: a mean of two bearings taken as numbers is not a
//! bearing. Which variables want which palette in general is #1063's, and not
//! this rule's.
//!
//! The rule is here so every host agrees (ADR-0006): the Node addon and the
//! browser module both answer with [`default_palette`]. What a host does with
//! the answer is [`PaletteDefault::apply_to_render`]: the user's own choice wins, the
//! colormap and the range each on their own.

use crate::Error;
use crate::api::{MessageFingerprint, PaletteDefault, PaletteReason};
use crate::render::RenderOptions;
use crate::session::PaletteOptions;

/// What [`default_palette`] reads about a field: its units, its CF
/// `standard_name`, the name its GRIB parameter table gives it, what was done
/// to make it, and the combine that made it, each `None` when there is none.
///
/// A host fills it from what it already holds: `MessageInfo::units`,
/// `MessageInfo::parameter` and `MessageInfo::fingerprint` for a GRIB
/// message; `VariableInfo::units`, `standard_name`, `long_name`,
/// `valid_range` and `cell_methods` for a variable; and the Compare
/// operation's wire tag when the map is a combine. It passes them as read:
/// [`default_palette`] makes every judgment itself.
///
/// `#[non_exhaustive]`: build one with [`Default`] and the `with_*` setters.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct PaletteSubject {
    /// The field's units, as the message or the variable states them.
    pub units: Option<String>,
    /// The variable's CF `standard_name`. A GRIB message has none.
    pub standard_name: Option<String>,
    /// The parameter's name, as its GRIB table gives it
    /// (`MessageInfo::parameter`).
    pub parameter: Option<String>,
    /// The variable's `long_name`, read in place of the `standard_name` when
    /// it has none.
    pub long_name: Option<String>,
    /// The variable's valid range in physical units, low end first
    /// (`VariableInfo::valid_range`). A direction whose range is one turn
    /// (−180 to 180, say) is drawn over it rather than over 0 to 360.
    pub valid_range: Option<[f64; 2]>,
    /// The GRIB message's fingerprint (`MessageInfo::fingerprint`), whose
    /// product template and time-range codes say whether the message is a
    /// statistic that is not a value of its parameter, such as a spread.
    /// `None` for a variable. Declared as a message listing returns it, every
    /// key present, since a host passes that back unchanged.
    #[serde(default)]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "fingerprint_as_returned_or_null")
    )]
    pub fingerprint: Option<MessageFingerprint>,
    /// The variable's CF `cell_methods` (`VariableInfo::cell_methods`),
    /// which says the same for a NetCDF or Zarr variable. `None` for a GRIB
    /// message, or a variable that states none.
    pub cell_methods: Option<String>,
    /// The combine the field came from, as one of the `value` tags
    /// `fieldglass::combine_ops` lists (`"a_minus_b"`), or `None` for a field
    /// as read. A combine's result is judged by the combine alone.
    pub combine_op: Option<String>,
}

crate::vocabulary::with_setters!(PaletteSubject {
    Some units: String => with_units,
    Some standard_name: String => with_standard_name,
    Some parameter: String => with_parameter,
    Some long_name: String => with_long_name,
    Some valid_range: [f64; 2] => with_valid_range,
    Some fingerprint: MessageFingerprint => with_fingerprint,
    Some cell_methods: String => with_cell_methods,
    Some combine_op: String => with_combine_op,
});

/// The schema of [`PaletteSubject::fingerprint`]: the `MessageFingerprint` a
/// listing returns, or `null`. Generated for deserializing, the fingerprint
/// would be a second shape under the same name, its `Option` keys optional,
/// and the declarations have one type per name; a host has only the returned
/// one to pass.
#[cfg(feature = "schema")]
fn fingerprint_as_returned_or_null(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "anyOf": [{ "$ref": "#/$defs/MessageFingerprint" }, { "type": "null" }]
    })
}

/// Whether the field is a value of its parameter rather than a statistic
/// that is not one (a spread, a standard deviation, a sum, a difference, a
/// probability), by what `subject` says was done to make it. See the module
/// docs for the codes: each is an allow-list for GRIB2, so a code this does
/// not know is not a value.
fn is_a_value_of_its_parameter(subject: &PaletteSubject) -> bool {
    let by_codes = match &subject.fingerprint {
        Some(MessageFingerprint::Grib2 {
            product_template,
            derived_forecast,
            statistics,
            ..
        }) => {
            !matches!(product_template, 5 | 9)
                && derived_forecast.is_none_or(|code| matches!(code, 0 | 1 | 6 | 8 | 9))
                && statistics
                    .iter()
                    .all(|step| matches!(step.process, 0 | 2 | 3 | 13 | 101))
        }
        Some(MessageFingerprint::Grib1 { time_range, .. }) => !matches!(
            time_range,
            4 | 5 | 114 | 116 | 118 | 119 | 124 | 125 | 128 | 129 | 134..=137 | 139
        ),
        None => true,
    };
    by_codes
        && subject
            .cell_methods
            .as_deref()
            .is_none_or(fieldglass_core::direction::cell_methods_keep_a_bearing)
}

/// The colormap a difference is drawn with.
const DIFFERENCE_COLORMAP: &str = "balance";
/// The colormap a direction is drawn with.
const DIRECTION_COLORMAP: &str = "phase";

/// The palette `subject` is drawn with when the user has chosen none, or
/// `None` when it has no default of its own and is drawn as any field is. See
/// the module docs for the rule.
///
/// # Errors
///
/// [`Error::InvalidOption`] when [`PaletteSubject::combine_op`] is not a tag
/// this build knows, naming the nearest one, and for any tag in a build
/// without the `analysis` feature, which combines nothing.
pub fn default_palette(subject: &PaletteSubject) -> Result<Option<PaletteDefault>, Error> {
    if let Some(tag) = subject.combine_op.as_deref() {
        return Ok(is_difference(tag)?.then(|| PaletteDefault {
            colormap: DIFFERENCE_COLORMAP.to_string(),
            reason: PaletteReason::Difference,
            range_min: None,
            range_max: None,
            range_center: Some(0.0),
            note: "diverging, centered on 0: difference".to_string(),
        }));
    }
    // cfgrib wrote `unknown` for a parameter it had no CF name for: no name.
    let standard_name = subject
        .standard_name
        .as_deref()
        .filter(|name| !name.trim().eq_ignore_ascii_case("unknown"));
    // A `long_name` stands in for a missing `standard_name`, never beside
    // one: a standard name that says what the field is wins.
    let long_name = subject
        .long_name
        .as_deref()
        .filter(|_| standard_name.is_none());
    let named = |name: Option<&str>| {
        fieldglass_core::direction::is_direction(subject.units.as_deref(), standard_name, name)
    };
    let direction = (named(subject.parameter.as_deref()) || named(long_name))
        && is_a_value_of_its_parameter(subject);
    let [range_min, range_max] = subject
        .valid_range
        .filter(|&[low, high]| is_one_turn(low, high))
        .unwrap_or([0.0, 360.0]);
    Ok(direction.then(|| PaletteDefault {
        colormap: DIRECTION_COLORMAP.to_string(),
        reason: PaletteReason::Direction,
        range_min: Some(range_min),
        range_max: Some(range_max),
        range_center: None,
        note: "cyclic: direction".to_string(),
    }))
}

/// Whether `low` to `high` is one whole turn, 360°, so a cyclic map's two
/// ends, one color, fall on one bearing. To a millionth of the turn: a range
/// unpacked by a `float` `scale_factor` such as 0.01 (0.0099999998) misses
/// 360 by a few millionths of a degree.
fn is_one_turn(low: f64, high: f64) -> bool {
    low.is_finite() && high.is_finite() && ((high - low) - 360.0).abs() <= 360.0 * 1e-6
}

/// Whether the combine `tag` names is a difference, A − B or B − A.
#[cfg(feature = "analysis")]
fn is_difference(tag: &str) -> Result<bool, Error> {
    use fieldglass_core::CombineOp;
    Ok(matches!(
        crate::combine::op_from_wire(tag)?,
        CombineOp::Difference | CombineOp::ReverseDifference
    ))
}

/// A build without `analysis` combines nothing, so it knows no tag.
#[cfg(not(feature = "analysis"))]
fn is_difference(tag: &str) -> Result<bool, Error> {
    Err(Error::invalid_option(format!(
        "this build combines no fields (the `analysis` feature is off), so the combine op \
         {tag:?} names nothing"
    )))
}

impl PaletteDefault {
    /// Render options with this default applied where the user has not
    /// chosen: the colormap when `options` names none (neither
    /// [`colormap`](RenderOptions::colormap) nor
    /// [`colormap_table`](RenderOptions::colormap_table)), and the range when
    /// it gives neither end and no center and the scale is linear. A choice
    /// of the user's is kept whole: one range end given takes the other from
    /// the data, as it would for any field, rather than from this default.
    /// A log10 scale is a choice about the range too, and this default's
    /// ranges (0 to 360, or centered on 0) have no logarithm at their low
    /// end, so under one the range is left to the data.
    #[must_use]
    pub fn apply_to_render(&self, mut options: RenderOptions) -> RenderOptions {
        (
            options.colormap,
            options.range_min,
            options.range_max,
            options.range_center,
        ) = self.fill(
            options.colormap.take(),
            options.colormap_table.is_some(),
            [options.range_min, options.range_max, options.range_center],
            options.scale_mode.is_logarithmic(),
        );
        options
    }

    /// [`apply_to_render`](Self::apply_to_render) for the options
    /// `Session::render` and `Session::palette` take, by the same rule.
    #[must_use]
    pub fn apply_to_palette(&self, mut options: PaletteOptions) -> PaletteOptions {
        (options.colormap, options.min, options.max, options.center) = self.fill(
            options.colormap.take(),
            options.colormap_table.is_some(),
            [options.min, options.max, options.center],
            options.scale.is_logarithmic(),
        );
        options
    }

    /// The colormap and the range ends after this default fills what the
    /// user left unset: the one rule both `apply_to_*` follow.
    fn fill(
        &self,
        colormap: Option<String>,
        table: bool,
        range: [Option<f64>; 3],
        log10: bool,
    ) -> (Option<String>, Option<f64>, Option<f64>, Option<f64>) {
        let colormap = if colormap.is_none() && !table {
            Some(self.colormap.clone())
        } else {
            colormap
        };
        let [min, max, center] = if !log10 && range.iter().all(Option::is_none) {
            [self.range_min, self.range_max, self.range_center]
        } else {
            range
        };
        (colormap, min, max, center)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "analysis")]
    use crate::render::Projection;
    #[cfg(feature = "analysis")]
    use fieldglass_core::warp::Resampling;

    fn subject() -> PaletteSubject {
        PaletteSubject::default()
    }

    #[cfg(feature = "analysis")]
    #[test]
    fn a_difference_is_balance_centered_on_zero_either_way_round() {
        for tag in ["a_minus_b", "b_minus_a"] {
            let d = default_palette(&subject().with_combine_op(tag.into()))
                .expect("a known op")
                .expect("a difference has a default");
            assert_eq!(d.colormap, "balance");
            assert_eq!(d.reason, PaletteReason::Difference);
            assert_eq!(
                (d.range_min, d.range_max, d.range_center),
                (None, None, Some(0.0))
            );
        }
    }

    #[cfg(feature = "analysis")]
    #[test]
    fn other_combines_have_none_even_of_directions() {
        let direction = subject()
            .with_units("degree".into())
            .with_standard_name("wind_from_direction".into());
        for tag in ["a_plus_b", "mean", "ratio"] {
            assert_eq!(
                default_palette(&direction.clone().with_combine_op(tag.into())).expect("known"),
                None,
                "{tag}"
            );
        }
    }

    #[cfg(feature = "analysis")]
    #[test]
    fn an_unknown_combine_is_refused_not_read_as_none() {
        let err = default_palette(&subject().with_combine_op("a_minus_c".into()))
            .expect_err("an unknown tag");
        assert!(matches!(err, Error::InvalidOption { .. }), "{err:?}");
        assert!(
            err.to_string().contains("a_minus_b"),
            "names the nearest: {err}"
        );
    }

    #[cfg(not(feature = "analysis"))]
    #[test]
    fn a_build_that_combines_nothing_refuses_every_combine() {
        for tag in ["a_minus_b", "mean"] {
            let err = default_palette(&subject().with_combine_op(tag.into()))
                .expect_err("no op is known");
            assert_eq!(err.code(), "invalid_option");
            assert!(err.to_string().contains("analysis"), "{err}");
        }
    }

    #[test]
    fn a_direction_is_phase_over_the_circle() {
        for s in [
            subject()
                .with_units("degree true".into())
                .with_parameter("Wind direction (from which blowing)".into()),
            subject()
                .with_units("degree".into())
                .with_standard_name("wind_from_direction".into()),
        ] {
            let d = default_palette(&s)
                .expect("no combine")
                .expect("a direction");
            assert_eq!(d.colormap, "phase");
            assert_eq!(d.reason, PaletteReason::Direction);
            assert_eq!(
                (d.range_min, d.range_max, d.range_center),
                (Some(0.0), Some(360.0), None)
            );
        }
    }

    #[test]
    fn a_statistic_that_is_not_a_value_is_no_direction() {
        let wdir = subject()
            .with_units("degree".into())
            .with_standard_name("wind_from_direction".into());
        let is_direction = |s: &PaletteSubject| default_palette(s).expect("no combine").is_some();
        for (methods, kept) in [
            ("time: mean", true),
            ("time: maximum (interval: 1 hour)", true),
            ("time: standard_deviation", false),
            ("area: mean time: variance", false),
            ("time: sum", false),
        ] {
            assert_eq!(
                is_direction(&wdir.clone().with_cell_methods(methods.into())),
                kept,
                "{methods}"
            );
        }
        assert!(is_direction(&wdir));
    }

    /// A GRIB2 fingerprint of a wind direction with the given product
    /// template, derived forecast and statistical processes.
    fn grib2(template: u16, derived: Option<u8>, processes: &[u8]) -> MessageFingerprint {
        let statistics: Vec<_> = processes
            .iter()
            .map(|p| serde_json::json!({ "process": p, "lengthUnit": 1, "length": 6, "increment": 2 }))
            .collect();
        serde_json::from_value(serde_json::json!({
            "edition": "grib2",
            "discipline": 0,
            "productTemplate": template,
            "productOctets": null,
            "ensembleType": null,
            "ensembleMember": null,
            "derivedForecast": derived,
            "localCentre": null,
            "parameterCategory": 2,
            "parameterNumber": 0,
            "firstSurface": null,
            "secondSurface": null,
            "referenceTime": "2026-01-01T00:00:00Z",
            "forecastTimeUnit": 1,
            "forecastTime": 0,
            "rangeEnd": null,
            "statistics": statistics,
            "gridTemplate": 0,
            "dimensions": [2, 2],
            "dataPoints": 4,
        }))
        .expect("a GRIB2 fingerprint")
    }

    #[test]
    fn grib2_codes_are_an_allow_list() {
        let wdir = subject()
            .with_units("degree true".into())
            .with_parameter("Wind direction (from which blowing)".into());
        let kept = |fp: MessageFingerprint| {
            default_palette(&wdir.clone().with_fingerprint(fp))
                .expect("no combine")
                .is_some()
        };
        assert!(kept(grib2(0, None, &[])));
        for process in [0, 2, 3, 13, 101] {
            assert!(kept(grib2(8, None, &[process])), "process {process}");
            // Every step is read, not the first only.
            assert!(!kept(grib2(8, None, &[process, 6])), "{process} then 6");
        }
        for process in [1, 4, 5, 6, 7, 8, 9, 10, 11, 12, 100, 102, 14, 255] {
            assert!(!kept(grib2(8, None, &[process])), "process {process}");
        }
        for derived in [0, 1, 6, 8, 9] {
            assert!(kept(grib2(2, Some(derived), &[])), "derived {derived}");
        }
        for derived in [2, 3, 4, 5, 7, 10, 11, 255] {
            assert!(!kept(grib2(2, Some(derived), &[])), "derived {derived}");
        }
        for template in [5, 9] {
            assert!(!kept(grib2(template, None, &[])), "template {template}");
        }
    }

    #[test]
    fn grib1_time_ranges_of_variance_or_accumulation_are_no_direction() {
        let grib1 = |time_range: u8| MessageFingerprint::Grib1 {
            table_version: 2,
            parameter: 31,
            local_centre: None,
            level_type: 105,
            level_octets: [0, 10],
            reference_time: "2026-01-01T00:00:00Z".into(),
            time_unit: 1,
            p1: 0,
            p2: 0,
            time_range,
            extension_octets: None,
            grid_type: Some(0),
            grid_number: None,
            dimensions: Some([2, 2]),
        };
        let wdir = subject()
            .with_units("deg".into())
            .with_parameter("Wind direction (from which blowing)".into());
        for (time_range, kept) in [
            (0, true),
            (3, true),
            (113, true),
            (123, true),
            (130, true),
            (133, true),
            (138, true),
            (140, true),
            (200, true),
            (4, false),
            (5, false),
            (118, false),
            (119, false),
            (125, false),
            (128, false),
            (129, false),
            (134, false),
            (135, false),
            (136, false),
            (137, false),
            (139, false),
        ] {
            let s = wdir.clone().with_fingerprint(grib1(time_range));
            assert_eq!(
                default_palette(&s).expect("no combine").is_some(),
                kept,
                "time range {time_range}"
            );
        }
    }

    #[test]
    fn an_unknown_standard_name_is_none() {
        let mwd = subject()
            .with_units("Degree true".into())
            .with_standard_name("unknown".into())
            .with_long_name("Mean wave direction".into());
        assert!(default_palette(&mwd).expect("no combine").is_some());
    }

    #[test]
    fn a_valid_range_of_one_turn_is_the_range() {
        let cdir = subject()
            .with_units("degree".into())
            .with_standard_name("sea_water_velocity_to_direction".into());
        let range = |valid: Option<[f64; 2]>| {
            let s = match valid {
                Some(v) => cdir.clone().with_valid_range(v),
                None => cdir.clone(),
            };
            let d = default_palette(&s)
                .expect("no combine")
                .expect("a direction");
            (d.range_min, d.range_max)
        };
        assert_eq!(range(Some([-180.0, 180.0])), (Some(-180.0), Some(180.0)));
        assert_eq!(range(Some([0.0, 360.0])), (Some(0.0), Some(360.0)));
        // A range that is not one turn says where values are, not where the
        // circle closes: 0 to 360 still.
        for valid in [
            [0.0, 359.0],
            [0.0, 720.0],
            [-90.0, 90.0],
            [f64::NEG_INFINITY, 180.0],
        ] {
            assert_eq!(range(Some(valid)), (Some(0.0), Some(360.0)), "{valid:?}");
        }
        assert_eq!(range(None), (Some(0.0), Some(360.0)));
    }

    #[test]
    fn a_long_name_stands_in_for_a_missing_standard_name() {
        let mwd = subject()
            .with_units("Degree true".into())
            .with_long_name("Mean wave direction".into());
        assert!(default_palette(&mwd).expect("no combine").is_some());
        // Beside a standard name that says otherwise, it is not read.
        let sst = mwd.with_standard_name("sea_surface_temperature".into());
        assert!(default_palette(&sst).expect("no combine").is_none());
    }

    #[test]
    fn any_other_field_has_none() {
        for s in [
            subject(),
            subject()
                .with_units("K".into())
                .with_parameter("Temperature".into()),
            subject()
                .with_units("degrees_north".into())
                .with_standard_name("latitude".into()),
            subject()
                .with_units("radian".into())
                .with_standard_name("wind_from_direction".into()),
        ] {
            assert_eq!(default_palette(&s).expect("no combine"), None, "{s:?}");
        }
    }

    #[cfg(feature = "analysis")]
    #[test]
    fn every_default_names_a_registered_colormap() {
        for s in [
            subject().with_combine_op("a_minus_b".into()),
            subject()
                .with_units("deg".into())
                .with_parameter("Wind direction".into()),
        ] {
            let d = default_palette(&s).expect("known").expect("a default");
            assert!(
                fieldglass_core::colormap::Colormap::by_name(&d.colormap).is_some(),
                "{d:?}"
            );
        }
    }

    #[cfg(feature = "analysis")]
    #[test]
    fn apply_fills_only_what_the_user_left_unset() {
        let diff = default_palette(&subject().with_combine_op("a_minus_b".into()))
            .expect("known")
            .expect("default");
        let dir = default_palette(
            &subject()
                .with_units("deg".into())
                .with_parameter("Wind direction".into()),
        )
        .expect("known")
        .expect("default");
        let base = RenderOptions::new(Projection::Source, Resampling::Nearest);

        // Nothing chosen: both halves applied.
        let o = diff.apply_to_render(base.clone());
        assert_eq!(o.colormap.as_deref(), Some("balance"));
        assert_eq!(
            (o.range_min, o.range_max, o.range_center),
            (None, None, Some(0.0))
        );
        let o = dir.apply_to_render(base.clone());
        assert_eq!(o.colormap.as_deref(), Some("phase"));
        assert_eq!(
            (o.range_min, o.range_max, o.range_center),
            (Some(0.0), Some(360.0), None)
        );

        // A colormap chosen, by name or as a table: kept, the range still
        // applied.
        let named = base
            .clone()
            .with_colormap(crate::ColormapChoice::Named("viridis".into()));
        let o = diff.apply_to_render(named);
        assert_eq!(o.colormap.as_deref(), Some("viridis"));
        assert_eq!(o.range_center, Some(0.0));
        let table = base
            .clone()
            .with_colormap(crate::ColormapChoice::Table(vec![0; 768]));
        let o = dir.apply_to_render(table);
        assert_eq!(o.colormap, None);
        assert_eq!((o.range_min, o.range_max), (Some(0.0), Some(360.0)));

        // A log10 scale: the colormap still, the range left to the data.
        for d in [&diff, &dir] {
            let o = d.apply_to_render(
                base.clone()
                    .with_scale_mode(fieldglass_core::ScaleMode::Log10),
            );
            assert_eq!(o.colormap.as_deref(), Some(d.colormap.as_str()));
            assert_eq!(
                (o.range_min, o.range_max, o.range_center),
                (None, None, None)
            );
            let p = d.apply_to_palette(
                PaletteOptions::default().with_scale(fieldglass_core::ScaleMode::Log10),
            );
            assert_eq!((p.min, p.max, p.center), (None, None, None));
            let p = d.apply_to_palette(PaletteOptions::default());
            assert_eq!(
                (p.colormap.as_deref(), p.min, p.max, p.center),
                (
                    Some(d.colormap.as_str()),
                    d.range_min,
                    d.range_max,
                    d.range_center
                )
            );
        }

        // Any part of a range chosen: the range is the user's, whole.
        for chosen in [
            base.clone().with_range_min(-2.0),
            base.clone().with_range_max(5.0),
            base.clone().with_range_center(1.0),
        ] {
            let o = dir.apply_to_render(chosen.clone());
            assert_eq!(
                (o.range_min, o.range_max, o.range_center),
                (chosen.range_min, chosen.range_max, chosen.range_center)
            );
            assert_eq!(o.colormap.as_deref(), Some("phase"));
            let o = diff.apply_to_render(chosen.clone());
            assert_eq!(
                (o.range_min, o.range_max, o.range_center),
                (chosen.range_min, chosen.range_max, chosen.range_center)
            );
        }
    }
}
