//! The one rule for a latitude a caller names, in a window or a center, and
//! the words it is refused in.
//!
//! Two surfaces ask it: the renderer, reading a Bounds box or an
//! orthographic center from `RenderOptions` or a window from `WarpOptions`
//! (behind `render`), and `ViewSpec::check`, reading a saved view's camera
//! and center (behind `view`). The renderer drew a latitude past a pole and
//! the view refused it, so a host could draw a window and not save it
//! (#2810). Both now ask this function, and it lives here rather than in
//! either so that a build with only one of the two features has it.

/// The words a latitude `lat` is refused in, to follow the name of what
/// holds it, or `None` when it is a number from -90 to 90: `is 95, a
/// latitude past a pole; it runs from -90 to 90`, or `is NaN, not a number`.
pub(crate) fn refused_latitude(lat: f64) -> Option<String> {
    if !lat.is_finite() {
        Some(format!("is {lat}, not a number"))
    } else if (-90.0..=90.0).contains(&lat) {
        None
    } else {
        Some(format!(
            "is {lat}, a latitude past a pole; it runs from -90 to 90"
        ))
    }
}
