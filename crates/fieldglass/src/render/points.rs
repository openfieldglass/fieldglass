//! A map of points: reports at their stations, colored by one element (#1998).
//!
//! A point feature (`Session::points`, ADR-0020 decision 7) has no grid, and
//! every target here draws through one: the warp sizes its raster from the
//! source grid, and the overlays project through the same target. So the
//! points are drawn over a **backdrop**, a regular lat/lon grid around them
//! with no values ([`backdrop_params`]). It decides the raster and the window
//! as a field's grid would, and nothing of it is painted. The points then go
//! through the forward map an overlay goes through, so a station lands on the
//! coastline the same call draws, and their colors through the same
//! [`color_range`](crate::color_range) and [`Palette`] a field's cells take
//! (ADR-0006 decision 3).

use fieldglass_core::RowOrder;
use fieldglass_core::colormap::Palette;
use fieldglass_core::error::counted;
use fieldglass_core::projection::{GridGeometry, LatLonParams, enclosing_lon_arc};
use fieldglass_core::{ProjectedPolylines, Scan};

use super::{
    Projection, ProjectionPreset, RenderOptions, ResolvedOptions, Source, overlay_polylines,
    project, with_overlay_map,
};
use crate::api::ColorRange;
use crate::error::Error;

/// How many cells the backdrop's longer side has. The warp sizes a raster
/// from its source grid, with a floor of 720 pixels for a reprojection, so
/// this is about the size a map of a field of that extent is drawn at.
const BACKDROP_CELLS: u32 = 720;

/// The margin around the points, as a share of their extent, so a station on
/// the edge of the group is not drawn on the edge of the map.
const MARGIN_SHARE: f64 = 0.1;

/// The least margin, in degrees: a single station, or stations in a line,
/// still get a map around them.
const MARGIN_MIN_DEG: f64 = 1.0;

/// The least extent of the window, in degrees, in a direction the stations
/// all but share ([`ONE_PLACE_DEG`]): one station, or stations at one place,
/// are drawn with the coastlines and borders around them rather than in a
/// window of nothing but the margin (#2677).
const MIN_SPAN_DEG: f64 = 10.0;

/// Stations spread less than this, in degrees, in a direction are at one
/// place in it, and the window takes [`MIN_SPAN_DEG`] that way. A group
/// spread wider, a city network of 1° among them, keeps its own margin.
const ONE_PLACE_DEG: f64 = 1.0;

/// The backdrop's shorter side is at least this share of its longer one.
const MIN_ASPECT: f64 = 0.5;

/// A map of points, as [`points_map`] draws it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PointsMap {
    width: u32,
    height: u32,
    pixels: Vec<Option<[f64; 2]>>,
    rgba: Vec<u8>,
    range: ColorRange,
    bounds: Option<[f64; 4]>,
}

impl PointsMap {
    /// Raster columns: the width a field's map over the same window has.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Raster rows.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Where each point is drawn, `[x, y]` in raster pixels from the top
    /// left, in the order the points were given; `None` for a point the
    /// target can't place or that falls outside the raster (the far side of
    /// an orthographic globe, or outside a manual window). A point exactly on
    /// the raster's edge, as a pole on a plain lat/lon map is, is kept.
    #[must_use]
    pub fn pixels(&self) -> &[Option<[f64; 2]>] {
        &self.pixels
    }

    /// Each point's color, four bytes (`r, g, b, a`) a point, in the order
    /// given. A point with no value is the palette's no-data color, which is
    /// transparent.
    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// The range the points were colored over, with its counts taken over the
    /// points, as a field's are over its cells.
    #[must_use]
    pub fn range(&self) -> &ColorRange {
        &self.range
    }

    /// `[lat_min, lat_max, lon_min, lon_max]` of the window drawn, for the
    /// lat/lon-box targets; `None` for the others, as [`super::Projected`]
    /// says.
    #[must_use]
    pub fn bounds(&self) -> Option<[f64; 4]> {
        self.bounds
    }
}

/// The latitude a backdrop for `options`' target frames stations up to.
/// Web Mercator draws no latitude past ±85.0511°, so its window is framed as
/// if a station beyond were at ±85°: the map is drawn around the band
/// nearest the stations, and a station past it is outside this view, as a
/// point outside any window is, rather than the whole map refused.
fn lat_limit(options: &RenderOptions) -> f64 {
    if options.projection == Projection::WebMercator {
        MERCATOR_FRAME_LAT
    } else {
        90.0
    }
}

/// [`lat_limit`] for Web Mercator: inside its ±85.0511° band, with room for
/// the window's margin to reach into it.
const MERCATOR_FRAME_LAT: f64 = 85.0;

/// The backdrop grid the points at `lat` and `lon` are drawn over: a regular
/// lat/lon grid around every point that has a position, with a margin of a
/// tenth of their extent (at least 1°) on each side, widened if needed so it
/// is no flatter than 2 to 1 either way, and to 10° ([`MIN_SPAN_DEG`]) in a
/// direction the stations spread less than 1° ([`ONE_PLACE_DEG`]), so one
/// station or stations at one place get a map with their surroundings in
/// it. It is the whole globe when there is
/// no such point, or when that window spans 180° of longitude or more, so
/// points spread over about 150° already get the globe. Its longer side has
/// 720 cells.
///
/// A point has a position when its latitude is within ±90 and its longitude
/// is finite, as `Session::points` gives only such points. The others are
/// left out of the window. Longitudes are taken modulo 360, and the window
/// crosses the antimeridian when that makes it narrower, so stations either
/// side of 180° get one map rather than one around the world.
///
/// Latitudes are framed as if clamped to ±`lat_limit` ([`lat_limit`]), so on
/// Web Mercator the window stops at ±85° plus its margin. Widening the window
/// stops there too, at the poles or at ±`lat_limit` if that is less, and
/// reaches the other way instead: a station at 84° N on Web Mercator gets a
/// window from 75° to 85°, inside the band the target draws, not one to 89°
/// that leaves it in the top quarter.
fn backdrop_params(lat: &[f64], lon: &[f64], lat_limit: f64) -> LatLonParams {
    let Some(st) = Stations::of(lat, lon) else {
        return global();
    };
    let lats = (
        st.lat_min.clamp(-lat_limit, lat_limit),
        st.lat_max.clamp(-lat_limit, lat_limit),
    );
    let (west, east_span) = (st.west, st.east_span);
    let margin = |span: f64| (span * MARGIN_SHARE).max(MARGIN_MIN_DEG);
    let lon_margin = margin(east_span);
    let mut west_edge = west - lon_margin;
    let mut lon_span = east_span + 2.0 * lon_margin;
    let lat_margin = margin(lats.1 - lats.0);
    let mut north = (lats.1 + lat_margin).min(90.0);
    let mut south = (lats.0 - lat_margin).max(-90.0);
    // No flatter than 2 to 1 either way: two stations on one parallel would
    // otherwise draw as a strip a few pixels tall. And no narrower than
    // `MIN_SPAN_DEG` in a direction the stations share, so one station has
    // its coastlines around it (#2677).
    let floor = |spread: f64| {
        if spread < ONE_PLACE_DEG {
            MIN_SPAN_DEG
        } else {
            0.0
        }
    };
    // Widening stops at the band the target draws, or at the margin where
    // that already reaches past it, and reaches the other way instead.
    let (top, bottom) = if lat_limit < 90.0 {
        (lat_limit.max(north), (-lat_limit).min(south))
    } else {
        (90.0, -90.0)
    };
    let lat_short = (lon_span * MIN_ASPECT).max(floor(lats.1 - lats.0)) - (north - south);
    if lat_short > 0.0 {
        north += lat_short / 2.0;
        south -= lat_short / 2.0;
        if north > top {
            south = (south - (north - top)).max(-90.0);
            north = top;
        }
        if south < bottom {
            north = (north + (bottom - south)).min(90.0);
            south = bottom;
        }
    }
    let lon_short = ((north - south) * MIN_ASPECT).max(floor(east_span)) - lon_span;
    if lon_short > 0.0 {
        west_edge -= lon_short / 2.0;
        lon_span += lon_short;
    }
    if lon_span >= 180.0 {
        return global();
    }
    let lat_span = north - south;
    let step = lon_span.max(lat_span) / f64::from(BACKDROP_CELLS - 1);
    // Enough steps to reach the far edge, so the window holds the whole
    // margin.
    let steps = |span: f64| ((span / step - 1e-9).ceil() as u32).clamp(1, BACKDROP_CELLS - 1);
    let rows = steps(lat_span);
    // A last row past the south pole moves the window north instead, so its
    // last row is on the pole and a station there is inside a row, not on
    // the raster's edge. Only a window that would then pass the north pole
    // drops that row.
    let (rows, north) = if north - f64::from(rows) * step < -90.0 {
        let raised = -90.0 + f64::from(rows) * step;
        if raised <= 90.0 {
            (rows, raised)
        } else {
            (rows - 1, north)
        }
    } else {
        (rows, north)
    };
    let (ni, nj) = (steps(lon_span) + 1, rows.max(1) + 1);
    let lon_first = normalized(west_edge);
    LatLonParams {
        ni,
        nj,
        lat_first: north,
        lon_first,
        lat_last: north - f64::from(nj - 1) * step,
        lon_last: normalized(lon_first + f64::from(ni - 1) * step),
    }
}

/// The whole globe at 0.5°, west to east from 180°W, north to south.
fn global() -> LatLonParams {
    let ni = BACKDROP_CELLS;
    let step = 360.0 / f64::from(ni);
    LatLonParams {
        ni,
        nj: 361,
        lat_first: 90.0,
        lon_first: -180.0,
        lat_last: -90.0,
        lon_last: 180.0 - step,
    }
}

/// A longitude in `[-180, 180)`.
fn normalized(lon: f64) -> f64 {
    (lon + 180.0).rem_euclid(360.0) - 180.0
}

/// Where the points that have a position are: their latitude range and mean,
/// and the narrowest longitude arc that holds them ([`enclosing_lon_arc`]),
/// across the antimeridian when that is narrower.
struct Stations {
    lat_min: f64,
    lat_max: f64,
    lat_mean: f64,
    /// The arc's western edge.
    west: f64,
    /// The arc's eastward span, 0 for one longitude.
    east_span: f64,
}

impl Stations {
    /// The points with a latitude within ±90 and a finite longitude, as
    /// `Session::points` gives only such points; `None` when there are none.
    fn of(lat: &[f64], lon: &[f64]) -> Option<Self> {
        let (mut lats, mut lons) = (Vec::new(), Vec::new());
        for (&la, &lo) in lat.iter().zip(lon) {
            if la.is_finite() && (-90.0..=90.0).contains(&la) && lo.is_finite() {
                lats.push(la);
                lons.push(lo.rem_euclid(360.0));
            }
        }
        if lats.is_empty() {
            return None;
        }
        let lat_min = lats.iter().copied().fold(f64::INFINITY, f64::min);
        let lat_max = lats.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        #[allow(clippy::cast_precision_loss)] // a count of points
        let lat_mean = lats.iter().sum::<f64>() / lats.len() as f64;
        let (west, east) = enclosing_lon_arc(&lons)?;
        Some(Self {
            lat_min,
            lat_max,
            lat_mean,
            west,
            east_span: east - west,
        })
    }

    /// The meridian in the middle of the arc, in `[-180, 180)`.
    fn middle_lon(&self) -> f64 {
        normalized(self.west + self.east_span / 2.0)
    }
}

/// The backdrop as a [`Source`] the warp and the overlays read.
fn backdrop_source(geometry: &GridGeometry) -> Source<'_> {
    let (ni, nj) = match geometry {
        GridGeometry::LatLon(p) => (p.ni, p.nj),
        // `backdrop_params` makes only a lat/lon grid.
        _ => (0, 0),
    };
    Source {
        geometry: Ok(geometry),
        ni,
        nj,
        scan: Scan::north_down(),
        family: "latlon",
        points_per_row: None,
    }
}

/// `options` with the view centered on the points, for a target that takes a
/// center and was given none: the orthographic globe on their mean latitude
/// and the middle of their longitude arc, the polar view on the pole of the
/// hemisphere their mean latitude is in, and the world maps on that
/// meridian. A center or preset the caller gave is kept. So stations in the
/// Pacific open on the side of the globe they are on, and Antarctic ones on
/// the south polar view, rather than behind the default views.
fn centered(options: &RenderOptions, lat: &[f64], lon: &[f64]) -> RenderOptions {
    let mut o = options.clone();
    if o.projection_preset.is_some() {
        return o;
    }
    let Some(st) = Stations::of(lat, lon) else {
        return o;
    };
    let (lat, lon) = (st.lat_mean, st.middle_lon());
    match o.projection {
        Projection::Orthographic => {
            o.center_lat.get_or_insert(lat);
            o.center_lon.get_or_insert(lon);
        }
        Projection::PolarStereographic => {
            if lat < 0.0 {
                o.projection_preset = Some(ProjectionPreset::South);
            }
            o.center_lon.get_or_insert(lon);
        }
        Projection::Mollweide | Projection::Robinson | Projection::EqualEarth => {
            o.center_lon.get_or_insert(lon);
        }
        _ => {}
    }
    o
}

/// Refuse columns that aren't one entry a point.
fn same_length(lat: &[f64], lon: &[f64], values: usize) -> Result<(), Error> {
    if lat.len() == lon.len() && lon.len() == values {
        Ok(())
    } else {
        Err(Error::invalid_option(format!(
            "points need one latitude, longitude and value each: {}, {} and {} {} given",
            counted(lat.len(), "latitude"),
            counted(lon.len(), "longitude"),
            counted(values, "value"),
            if values == 1 { "was" } else { "were" }
        )))
    }
}

/// Draw points at `lat` and `lon` colored by `values` (`None` for no value),
/// onto the target `options` names, over a lat/lon backdrop around them. On
/// Web Mercator the backdrop is framed as if no station were past ±85°, and
/// a station beyond that is outside the view. A globe, a polar view or a
/// world map given no center or preset is centered on the points.
///
/// The color range is [`color_range`](crate::color_range) over the present
/// values, with the manual ends, center and scale `options` gives, and each
/// point is colored by the [`Palette`] a field's cell with that value would
/// take. Its counts are over the points: `present` counts the points with a
/// value, `total` every point.
///
/// # Errors
///
/// [`Error::InvalidOption`] for columns of different lengths, a bad option,
/// or a manual range that doesn't hold (with its `RangeRefusal`), as a
/// field's render refuses it.
pub fn points_map(
    lat: &[f64],
    lon: &[f64],
    values: &[Option<f64>],
    options: &RenderOptions,
) -> Result<PointsMap, Error> {
    same_length(lat, lon, values.len())?;
    let params = backdrop_params(lat, lon, lat_limit(options));
    let options = &centered(options, lat, lon);
    let resolved = ResolvedOptions::parse(options)?;
    let extremes = fieldglass_core::colormap::min_max_ignoring_mask(values.iter().copied());
    let range = crate::color_range(
        extremes,
        resolved.range_min,
        resolved.range_max,
        resolved.range_center,
        resolved.scale,
    )?;

    let geometry = GridGeometry::LatLon(params);
    let source = backdrop_source(&geometry);
    let cells = (source.ni as usize) * (source.nj as usize);
    // The backdrop has no values: only its raster and window are kept.
    let drawn = project(&source, &vec![None; cells], options)?;
    let pixels = place(&source, options, lat, lon)?;

    let (lo, hi) = range.paint_domain();
    let palette = Palette::build(
        &resolved.colormap,
        crate::render::ramp_order(resolved.reverse_colormap),
        lo,
        hi,
        resolved.scale,
    );
    let flat: Vec<f64> = values.iter().map(|v| v.unwrap_or(f64::NAN)).collect();
    let mask: Vec<u8> = values.iter().map(|v| u8::from(v.is_some())).collect();
    let n = u32::try_from(flat.len()).map_err(|_| {
        Error::unsupported(format!("{} points are more than a map holds", flat.len()))
    })?;
    // One row of `n` cells: the painter a field's raster goes through.
    let (rgba, counts) = palette.paint_counted(&flat, Some(&mask), n, 1, RowOrder::AsGiven);
    Ok(PointsMap {
        width: drawn.width,
        height: drawn.height,
        pixels,
        rgba,
        range: range.counted(&counts, u64::from(n)),
        bounds: drawn.bounds,
    })
}

/// Where each point is drawn on the raster `options` gives the backdrop:
/// through the overlays' forward map, so a point and a coastline vertex at
/// the same place land on the same pixel.
fn place(
    source: &Source<'_>,
    options: &RenderOptions,
    lat: &[f64],
    lon: &[f64],
) -> Result<Vec<Option<[f64; 2]>>, Error> {
    with_overlay_map(None, source, options, |map, raster| {
        let (w, h) = (f64::from(raster.width), f64::from(raster.height));
        lat.iter()
            .zip(lon)
            .map(|(&la, &lo)| {
                if !(la.is_finite() && lo.is_finite() && (-90.0..=90.0).contains(&la)) {
                    return None;
                }
                let at = map.lonlat_to_pixel(la, normalized(lo))?;
                let (x, y) = raster.drawn(at);
                Some([on_raster(x, w)?, on_raster(y, h)?])
            })
            .collect()
    })
}

/// How far past the raster's edge, in pixels, a point is still on it: the
/// float noise of the forward map. A pole on a plain lat/lon map lands on the
/// raster's bottom or top edge, and comes out a hair past it.
const EDGE_NOISE_PX: f64 = 1e-6;

/// `v` as a position on a raster side `n` pixels long, or `None` when it is
/// off it. The edges themselves are on it, since a window's edge (a pole, a
/// manual bound) is where a point there is drawn; a point past an edge by no
/// more than [`EDGE_NOISE_PX`] is put on the edge.
fn on_raster(v: f64, n: f64) -> Option<f64> {
    (v >= -EDGE_NOISE_PX && v <= n + EDGE_NOISE_PX).then(|| v.clamp(0.0, n))
}

/// Project polylines (a coastline, a graticule) onto the raster
/// [`points_map`] draws the points at `lat` and `lon` on, with the same
/// `options`. Only the positions are read: the backdrop is the same however
/// the points are colored.
///
/// # Errors
///
/// [`Error::InvalidOption`] for a bad option or columns of different
/// lengths.
pub fn points_overlay(
    lat: &[f64],
    lon: &[f64],
    options: &RenderOptions,
    latlon: &[f64],
    ring_lengths: &[u32],
) -> Result<ProjectedPolylines, Error> {
    same_length(lat, lon, lon.len())?;
    let params = backdrop_params(lat, lon, lat_limit(options));
    let options = centered(options, lat, lon);
    let geometry = GridGeometry::LatLon(params);
    overlay_polylines(&backdrop_source(&geometry), &options, latlon, ring_lengths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{Projection, ProjectionPreset};
    use fieldglass_core::warp::Resampling;

    fn options(projection: Projection) -> RenderOptions {
        RenderOptions::new(projection, Resampling::Nearest)
    }

    fn params(lat: &[f64], lon: &[f64]) -> LatLonParams {
        backdrop_params(lat, lon, 90.0)
    }

    /// German stations get a window over Germany with a margin, not the
    /// world, and the longer side has 720 cells.
    #[test]
    fn the_backdrop_is_around_the_stations() {
        let p = params(&[47.5, 54.5, 51.0], &[6.0, 14.5, 10.0]);
        // Latitude 7° plus 1° either side; longitude 8.5° plus 1° either side.
        assert!((p.lat_first - 55.5).abs() < 1e-9, "{p:?}");
        assert!((p.lon_first - 5.0).abs() < 1e-9, "{p:?}");
        assert_eq!(p.ni, BACKDROP_CELLS, "the longer side, longitude");
        assert!(p.nj < p.ni);
        assert!((p.lon_last - 15.5).abs() < 1e-6, "{p:?}");
        assert!(
            p.lat_last <= 46.5 + 1e-9 && p.lat_last > 46.5 - 0.02,
            "{p:?}"
        );
        let south = params(&[-89.5, -80.0], &[0.0, 10.0]);
        assert!(south.lat_last >= -90.0, "no row past the pole: {south:?}");
    }

    /// Stations either side of 180° get one window across it.
    #[test]
    fn a_window_crosses_the_antimeridian_when_that_is_narrower() {
        let p = params(&[10.0, 20.0], &[175.0, -175.0]);
        assert!((p.lon_first - 174.0).abs() < 1e-9, "{p:?}");
        assert!((p.lon_last - -174.0).abs() < 1e-6, "{p:?}");
    }

    /// No position, or stations around the world, is the whole globe; a
    /// point past the pole or with no longitude doesn't count.
    #[test]
    fn no_position_or_a_world_of_stations_is_the_globe() {
        assert_eq!(params(&[], &[]), global());
        assert_eq!(params(&[95.0, f64::NAN], &[0.0, 1.0]), global());
        assert_eq!(params(&[0.0, 0.0, 0.0], &[0.0, 120.0, 240.0]), global());
        let one = params(&[50.0, 95.0], &[10.0, 100.0]);
        assert!(
            (one.lon_first - 5.0).abs() < 1e-9,
            "the point past the pole is left out: {one:?}"
        );
    }

    /// A point is drawn where the coastline's vertex at the same place is.
    #[test]
    fn a_point_lands_where_an_overlay_vertex_does() {
        let (lat, lon) = ([50.0, 52.0, 48.0], [8.0, 13.0, 11.0]);
        for projection in [
            Projection::Source,
            Projection::Equirectangular,
            Projection::Orthographic,
        ] {
            let o = options(projection);
            let map = points_map(&lat, &lon, &[Some(1.0), Some(2.0), None], &o).unwrap();
            let line = points_overlay(&lat, &lon, &o, &[52.0, 13.0, 52.0, 13.0], &[2]).unwrap();
            let at = map.pixels()[1].expect("placed");
            assert!(
                (at[0] - line.xy[0]).abs() < 1e-9 && (at[1] - line.xy[1]).abs() < 1e-9,
                "{projection:?}: {at:?} against {:?}",
                &line.xy[..2]
            );
            assert!(map.width() > 0 && map.height() > 0);
        }
    }

    /// A point is colored as a field's cell of the same value is, and one
    /// with no value is transparent and not counted present.
    #[test]
    fn a_point_takes_the_color_a_cell_would() {
        let o = options(Projection::Equirectangular);
        let map = points_map(
            &[50.0, 51.0, 52.0],
            &[8.0, 9.0, 10.0],
            &[Some(270.0), Some(290.0), None],
            &o,
        )
        .unwrap();
        assert_eq!(map.range().used(), Some((270.0, 290.0)));
        assert_eq!((map.range().present, map.range().total), (2, 3));
        let resolved = ResolvedOptions::parse(&o).unwrap();
        let palette = Palette::build(
            &resolved.colormap,
            crate::RampOrder::Forward,
            270.0,
            290.0,
            resolved.scale,
        );
        assert_eq!(&map.rgba()[0..4], &palette.rgba(270.0));
        assert_eq!(&map.rgba()[4..8], &palette.rgba(290.0));
        assert_eq!(&map.rgba()[8..12], &[0, 0, 0, 0]);
    }

    /// A manual range colors over its ends and counts what falls outside.
    #[test]
    fn a_manual_range_is_kept_and_counted() {
        let o = options(Projection::Equirectangular).with_range_min(280.0);
        let map = points_map(&[50.0, 51.0], &[8.0, 9.0], &[Some(270.0), Some(290.0)], &o).unwrap();
        assert_eq!(map.range().used(), Some((280.0, 290.0)));
        assert_eq!(map.range().below, 1);
    }

    /// Columns of different lengths are refused rather than paired up short.
    #[test]
    fn columns_of_different_lengths_are_refused() {
        let o = options(Projection::Equirectangular);
        assert!(points_map(&[50.0], &[8.0, 9.0], &[Some(1.0)], &o).is_err());
        assert!(points_map(&[50.0], &[8.0], &[Some(1.0), None], &o).is_err());
        assert!(points_overlay(&[50.0], &[], &o, &[], &[]).is_err());
    }

    /// One station, or stations all at one place, get a map at least
    /// `MIN_SPAN_DEG` across each way, centered on them, so the coastlines
    /// around them are in it (#2677); one near a pole keeps the span by
    /// reaching further from the pole. Drawn through `points_map`, the
    /// window it reports is that one.
    #[test]
    fn one_station_or_one_place_gets_a_map_around_it() {
        let span = |p: &LatLonParams| {
            (
                p.lat_first - p.lat_last,
                fieldglass_core::projection::eastward_lon_span(p.lon_first, p.lon_last),
            )
        };
        for (lat, lon) in [
            (vec![52.21], vec![14.12]),
            (vec![52.21; 4], vec![14.12; 4]),
            (vec![-33.9], vec![179.5]),
        ] {
            let p = params(&lat, &lon);
            let (tall, wide) = span(&p);
            assert!(
                tall >= MIN_SPAN_DEG - 1e-9 && wide >= MIN_SPAN_DEG - 1e-9,
                "{tall} by {wide}: {p:?}"
            );
            assert!(
                tall < MIN_SPAN_DEG + 0.1 && wide < MIN_SPAN_DEG + 0.1,
                "no wider than it needs: {tall} by {wide}"
            );
            let middle = p.lat_first - tall / 2.0;
            assert!((middle - lat[0]).abs() < 0.05, "centered: {p:?}");
        }
        let polar = params(&[89.0], &[0.0]);
        let (tall, _) = span(&polar);
        assert!(
            (polar.lat_first - 90.0).abs() < 1e-9 && tall >= MIN_SPAN_DEG - 1e-9,
            "{polar:?}"
        );
        let map = points_map(
            &[52.21, 52.21],
            &[14.12, 14.12],
            &[Some(1.0), Some(2.0)],
            &options(Projection::Equirectangular),
        )
        .unwrap();
        let [s, n, w, e] = map.bounds().expect("a lat/lon box target");
        assert!(
            n - s >= MIN_SPAN_DEG - 1e-6 && e - w >= MIN_SPAN_DEG - 1e-6,
            "{:?}",
            map.bounds()
        );
    }

    /// A group spread under 1° each way is at one place and gets the 10°
    /// window; one spread 2° keeps its own margin of 1°, so a city network
    /// isn't drawn small in the middle of a regional map (#2677). One spread
    /// exactly 1° keeps its margin too: "under" is strict.
    #[test]
    fn only_a_group_at_one_place_gets_the_least_extent() {
        let span = |p: &LatLonParams| {
            (
                p.lat_first - p.lat_last,
                fieldglass_core::projection::eastward_lon_span(p.lon_first, p.lon_last),
            )
        };
        let close = params(&[48.0, 48.5], &[11.0, 11.5]);
        let (tall, wide) = span(&close);
        assert!(
            (MIN_SPAN_DEG - 1e-9..MIN_SPAN_DEG + 0.1).contains(&tall)
                && (MIN_SPAN_DEG - 1e-9..MIN_SPAN_DEG + 0.1).contains(&wide),
            "0.5° is one place: {tall} by {wide}"
        );
        let city = params(&[48.0, 50.0], &[11.0, 13.0]);
        assert!((city.lat_first - 51.0).abs() < 1e-9, "{city:?}");
        assert!((city.lon_first - 10.0).abs() < 1e-9, "{city:?}");
        assert!((city.lon_last - 14.0).abs() < 1e-6, "{city:?}");
        assert!(
            city.lat_last <= 47.0 + 1e-9 && city.lat_last > 47.0 - 0.02,
            "2° keeps the margin of 1°: {city:?}"
        );
        // Exactly 1° is not one place: the window is the spread and a
        // margin of 1° each side, 3° each way, not 10° (#2754).
        let edge = params(&[48.0, 49.0], &[11.0, 12.0]);
        assert!((edge.lat_first - 50.0).abs() < 1e-9, "{edge:?}");
        assert!((edge.lon_first - 10.0).abs() < 1e-9, "{edge:?}");
        assert!((edge.lon_last - 13.0).abs() < 1e-6, "{edge:?}");
        assert!(
            edge.lat_last <= 47.0 + 1e-9 && edge.lat_last > 47.0 - 0.02,
            "1° keeps the margin of 1°: {edge:?}"
        );
    }

    /// On Web Mercator, which draws to ±85.05°, a station at 84° N gets a
    /// window that stops at 85° and reaches south instead, so it is not left
    /// at the top of a window running on to 89° (#2677).
    #[test]
    fn a_station_by_the_mercator_band_edge_has_its_window_inside_the_band() {
        let p = backdrop_params(&[84.0], &[20.0], MERCATOR_FRAME_LAT);
        assert!((p.lat_first - MERCATOR_FRAME_LAT).abs() < 1e-9, "{p:?}");
        assert!(
            (p.lat_last - (MERCATOR_FRAME_LAT - MIN_SPAN_DEG)).abs() < 0.02,
            "{p:?}"
        );
        let map = points_map(
            &[84.0],
            &[20.0],
            &[Some(1.0)],
            &options(Projection::WebMercator),
        )
        .unwrap();
        let at = map.pixels()[0].expect("placed");
        assert!(at[1] > 0.0 && at[1] < f64::from(map.height()), "{at:?}");
        // And at 84° S, the window stops at 85° S and reaches north.
        let south = backdrop_params(&[-84.0], &[20.0], MERCATOR_FRAME_LAT);
        assert!(
            (south.lat_first - (MIN_SPAN_DEG - MERCATOR_FRAME_LAT)).abs() < 1e-9,
            "{south:?}"
        );
        assert!(
            (south.lat_last + MERCATOR_FRAME_LAT).abs() < 0.02,
            "{south:?}"
        );
        // The plain map, which draws to the pole, still reaches to 89°.
        let plain = params(&[84.0], &[20.0]);
        assert!((plain.lat_first - 89.0).abs() < 1e-9, "{plain:?}");
    }

    /// Stations along one parallel get a map, not a strip.
    #[test]
    fn a_line_of_stations_is_not_drawn_as_a_strip() {
        let p = params(&[15.0, 15.2], &[-60.0, 60.0]);
        let tall = p.lat_first - p.lat_last;
        let wide = fieldglass_core::projection::eastward_lon_span(p.lon_first, p.lon_last);
        assert!(tall >= wide * 0.49, "{tall} by {wide}");
        assert!(p.lat_first >= 15.2 && p.lat_last <= 15.0, "{p:?}");
    }

    /// Stations in the Pacific open on the side of the globe they are on, and
    /// southern ones on the south polar view; a preset given is kept.
    #[test]
    fn a_globe_is_turned_to_the_stations() {
        let (lat, lon) = ([-20.0, -15.0], [175.0, -170.0]);
        let o = options(Projection::Orthographic);
        let map = points_map(&lat, &lon, &[Some(1.0), Some(2.0)], &o).unwrap();
        assert!(
            map.pixels().iter().all(Option::is_some),
            "both on the near side"
        );
        let c = centered(&o, &lat, &lon);
        assert!(
            c.center_lat.unwrap() < 0.0 && c.center_lon.unwrap().abs() > 170.0,
            "{c:?}"
        );
        let polar = centered(&options(Projection::PolarStereographic), &lat, &lon);
        assert_eq!(polar.projection_preset, Some(ProjectionPreset::South));
        let kept = centered(
            &o.clone().with_projection_preset(ProjectionPreset::Atlantic),
            &lat,
            &lon,
        );
        assert_eq!(kept.center_lat, None);
    }

    /// Every station of a polar network is on the polar view and the globe:
    /// the view centers on the stations, not on a backdrop that is the whole
    /// world and so has its middle on the equator.
    #[test]
    fn a_polar_network_is_all_on_the_polar_view_and_the_globe() {
        let antarctic: (&[f64], &[f64]) = (
            &[-90.0, -77.85, -66.28, -70.77],
            &[0.0, 166.67, 110.52, 11.83],
        );
        let arctic: (&[f64], &[f64]) = (
            &[90.0, 78.92, 71.29, 82.5, 64.5],
            &[0.0, 11.93, -156.79, -62.35, 40.5],
        );
        for (lat, lon) in [antarctic, arctic] {
            let values = vec![Some(1.0); lat.len()];
            for projection in [Projection::PolarStereographic, Projection::Orthographic] {
                let map = points_map(lat, lon, &values, &options(projection)).unwrap();
                let placed = map.pixels().iter().filter(|p| p.is_some()).count();
                assert_eq!(
                    placed,
                    lat.len(),
                    "{projection:?} at {lat:?}: {:?}",
                    map.pixels()
                );
            }
        }
    }

    /// A South Pole station alone (WMO 89009) is on the plain and the
    /// equirectangular map, though it lands on the raster's edge; so is one at
    /// the North Pole.
    #[test]
    fn a_pole_station_alone_is_on_the_map() {
        for projection in [Projection::Source, Projection::Equirectangular] {
            for lat in [-90.0, 90.0] {
                let map = points_map(&[lat], &[0.0], &[Some(1.0)], &options(projection)).unwrap();
                let at = map.pixels()[0].unwrap_or_else(|| panic!("{projection:?} at {lat}"));
                assert!(at[1] >= 0.0 && at[1] <= f64::from(map.height()), "{at:?}");
            }
        }
        assert_eq!(on_raster(360.000_000_000_001_5, 360.0), Some(360.0));
        assert_eq!(on_raster(-1e-9, 360.0), Some(0.0));
        assert_eq!(on_raster(360.01, 360.0), None);
        assert_eq!(on_raster(-0.01, 360.0), None);
    }

    /// Stations past Web Mercator's ±85.0511° band draw a map around the band
    /// nearest them, with those stations outside it, rather than refuse the
    /// map; stations inside the band are still placed.
    #[test]
    fn stations_past_the_mercator_band_are_outside_the_view() {
        let o = options(Projection::WebMercator);
        let pole = points_map(&[-90.0], &[0.0], &[Some(1.0)], &o).unwrap();
        assert!(pole.pixels()[0].is_none(), "{:?}", pole.pixels());
        assert!(pole.width() > 0 && pole.height() > 1);
        let line = points_overlay(&[-90.0], &[0.0], &o, &[-80.0, 0.0, -84.0, 10.0], &[2]);
        assert!(line.is_ok(), "{line:?}");
        let mixed = points_map(
            &[-90.0, -89.0, -75.0, 88.0],
            &[0.0, 40.0, 20.0, 10.0],
            &[Some(1.0), Some(2.0), Some(3.0), Some(4.0)],
            &o,
        )
        .unwrap();
        let placed: Vec<bool> = mixed.pixels().iter().map(Option::is_some).collect();
        assert_eq!(placed, [false, false, true, false]);
    }

    /// A point outside a manual window, or on the far side of a globe, has no
    /// pixel.
    #[test]
    fn a_point_off_the_picture_has_no_pixel() {
        let o =
            options(Projection::Orthographic).with_projection_preset(ProjectionPreset::Atlantic);
        let map = points_map(
            &[0.0, 0.0, 0.0],
            &[0.0, 120.0, 180.0],
            &[Some(1.0), Some(2.0), None],
            &o,
        )
        .unwrap();
        assert!(map.pixels()[0].is_some());
        assert!(map.pixels()[2].is_none(), "the far side of the globe");
    }
}
