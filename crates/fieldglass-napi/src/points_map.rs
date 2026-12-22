//! The station map's two calls (#1998): a BUFR file's points placed and
//! colored, and the overlays projected onto the same raster.
//!
//! Module functions rather than `Handle` methods: they read no file. The
//! extension takes a `PointFeatures` from `points` and hands its columns
//! here, so drawing again in another projection or colormap reads nothing
//! again. The drawing is the umbrella's (`fieldglass::render::points_map`);
//! this is its binding.

use super::*;
use crate::handle::{Polylines, object_arg, strict_object_arg};
use napi::bindgen_prelude::{Float64ArraySlice, Unknown};

/// The points a station map draws: one latitude, longitude and value each.
/// `values` is `NaN` for a point with no value, which is drawn uncolored.
//
// Borrowed views, as `Polylines` holds, so an empty array from Electron is
// read safely (#1247).
#[napi(object, object_to_js = false)]
pub struct MapPoints<'env> {
    /// Each point's latitude, in degrees north.
    #[napi(ts_type = "Float64Array")]
    pub lat: Float64ArraySlice<'env>,
    /// Each point's longitude, in degrees east.
    #[napi(ts_type = "Float64Array")]
    pub lon: Float64ArraySlice<'env>,
    /// Each point's value; `NaN` for none.
    #[napi(ts_type = "Float64Array")]
    pub values: Float64ArraySlice<'env>,
}

/// Lengths rather than the numbers, as `Polylines` prints.
impl std::fmt::Debug for MapPoints<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MapPoints")
            .field("lat.len", &self.lat.len())
            .field("lon.len", &self.lon.len())
            .field("values.len", &self.values.len())
            .finish()
    }
}

/// A station map, from `pointsMap`.
//
// A `#[napi(object)]` with bulk buffers, as `RenderedGrid` is (ADR-0006
// keeps buffers per host).
#[napi(object, use_nullable = true)]
pub struct PointsMap {
    /// Raster columns.
    pub width: i32,
    /// Raster rows.
    pub height: i32,
    /// Each point's column on the raster, in the order given; `NaN` for a
    /// point the projection can't place or that falls outside the raster.
    pub x: napi::bindgen_prelude::Float64Array,
    /// Each point's row, from the top; `NaN` where `x` is.
    pub y: napi::bindgen_prelude::Float64Array,
    /// Each point's color, four bytes (`r, g, b, a`) a point. A point with no
    /// value has alpha 0.
    pub rgba: napi::bindgen_prelude::Uint8Array,
    /// The range the points were colored over, and how many were below and
    /// above it: the API's `ColorRange`, counted over the points.
    #[napi(ts_type = "ColorRange")]
    pub range: serde_json::Value,
}

/// Place and color points for the station map (#1998), on the raster
/// `options` gives a regular lat/lon grid around them: the window a field
/// over the same stations would be drawn in, and the whole globe for the
/// world targets. Colors come from the API's color range over the present
/// values, with `options`' colormap, manual range and scale, as a field's
/// cells are colored. Throws `invalid_option` for columns of different
/// lengths, or an option or range a field's render refuses.
#[napi(js_name = "pointsMap")]
pub fn points_map_for_js(
    env: Env,
    #[napi(ts_arg_type = "MapPoints")] points: Unknown<'_>,
    #[napi(ts_arg_type = "RenderOptions")] options: Unknown<'_>,
) -> napi::Result<PointsMap> {
    let throw = |e: RenderError| e.throw(&env);
    let points: MapPoints<'_> = object_arg(&env, points, "points").map_err(throw)?;
    let options =
        strict_object_arg::<RenderOptions>(&env, options, "options object").map_err(throw)?;
    points_map(&points.lat, &points.lon, &points.values, &options).map_err(throw)
}

/// Lengths rather than the buffers, as `RenderedGrid` prints.
impl std::fmt::Debug for PointsMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PointsMap")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("x.len", &self.x.len())
            .field("rgba.len", &self.rgba.len())
            .field("range", &self.range)
            .finish()
    }
}

/// See `points_map_for_js`.
pub(crate) fn points_map(
    lat: &[f64],
    lon: &[f64],
    values: &[f64],
    options: &RenderOptions,
) -> Result<PointsMap, RenderError> {
    let engine = engine_options(options)?;
    let values: Vec<Option<f64>> = values.iter().map(|v| v.is_finite().then_some(*v)).collect();
    let map = fieldglass::render::points_map(lat, lon, &values, &engine)?;
    let (x, y): (Vec<f64>, Vec<f64>) = map
        .pixels()
        .iter()
        .map(|p| p.map_or((f64::NAN, f64::NAN), |[x, y]| (x, y)))
        .unzip();
    Ok(PointsMap {
        width: i32::try_from(map.width()).unwrap_or(i32::MAX),
        height: i32::try_from(map.height()).unwrap_or(i32::MAX),
        x: x.into(),
        y: y.into(),
        rgba: map.rgba().to_vec().into(),
        range: serde_json::to_value(map.range()).expect("a color range serializes"),
    })
}

/// Project polylines (a coastline, a graticule) onto the raster `pointsMap`
/// draws the same points on with the same `options`, as pixel-space runs for
/// the overlay canvas. Only the points' positions are read.
#[napi(js_name = "projectPointsOverlay")]
pub fn project_points_overlay_for_js(
    env: Env,
    #[napi(ts_arg_type = "MapPoints")] points: Unknown<'_>,
    #[napi(ts_arg_type = "RenderOptions")] options: Unknown<'_>,
    #[napi(ts_arg_type = "Polylines")] lines: Unknown<'_>,
) -> napi::Result<ProjectedOverlay> {
    let throw = |e: RenderError| e.throw(&env);
    let points: MapPoints<'_> = object_arg(&env, points, "points").map_err(throw)?;
    let options =
        strict_object_arg::<RenderOptions>(&env, options, "options object").map_err(throw)?;
    let lines: Polylines<'_> = object_arg(&env, lines, "polylines").map_err(throw)?;
    project_points_overlay(
        &points.lat,
        &points.lon,
        &options,
        &lines.latlon,
        &lines.ring_lengths,
    )
    .map_err(throw)
}

/// See `project_points_overlay_for_js`.
pub(crate) fn project_points_overlay(
    lat: &[f64],
    lon: &[f64],
    options: &RenderOptions,
    latlon: &[f64],
    ring_lengths: &[u32],
) -> Result<ProjectedOverlay, RenderError> {
    let engine = engine_options(options)?;
    let lines = fieldglass::render::points_overlay(lat, lon, &engine, latlon, ring_lengths)?;
    Ok(ProjectedOverlay::from_polylines(lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(projection: &str) -> RenderOptions {
        RenderOptions {
            projection: projection.to_string(),
            projection_preset: None,
            center_lat: None,
            center_lon: None,
            resampling: "nearest".to_string(),
            orientation: None,
            range_min: None,
            range_max: None,
            range_center: None,
            bounds_lat_min: None,
            bounds_lat_max: None,
            bounds_lon_min: None,
            bounds_lon_max: None,
            colormap: None,
            reverse_colormap: None,
            colormap_table: None,
            scale_mode: None,
            width: None,
            height: None,
        }
    }

    /// A point and an overlay vertex at the same place land on the same
    /// pixel, and a `NaN` value is a point with no color.
    #[test]
    fn a_point_is_drawn_where_its_overlay_vertex_is() {
        let (lat, lon) = ([50.0, 52.0], [8.0, 13.0]);
        let o = options("equirectangular");
        let map = points_map(&lat, &lon, &[280.0, f64::NAN], &o).unwrap();
        let line = project_points_overlay(&lat, &lon, &o, &[52.0, 13.0, 52.0, 13.0], &[2]).unwrap();
        assert_eq!(map.x[1], line.xy[0]);
        assert_eq!(map.y[1], line.xy[1]);
        assert_eq!(map.rgba[7], 0, "no value, no color");
        assert_eq!(map.rgba[3], 255);
        assert_eq!(map.range["present"], 1);
    }

    /// An unknown projection is refused as a field's render refuses it.
    #[test]
    fn a_bad_option_is_refused() {
        assert!(points_map(&[0.0], &[0.0], &[1.0], &options("plate_carree")).is_err());
    }
}
