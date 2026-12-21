//! Window sizes, positions, video aspect fit, and the side of the remote panel.

use std::str::FromStr;

use eframe::egui::{Rect, pos2, vec2};
use serde::Serialize;

const SIZE_FORM_ERROR: &str =
    "the window size must have the form <width>x<height>, for example 1280x720";
const SIZE_RANGE_ERROR: &str = "the window size must be from 640x400 to 7680x4320";
const POSITION_FORM_ERROR: &str = "the position must have the form <x>,<y>, for example 100,50";
const PANEL_SIDE_ERROR: &str = "the remote panel side must be right, left, or hidden";

/// The side of the window that shows the remote panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelSide {
    /// Put the remote panel at the right side of the video.
    #[default]
    Right,
    /// Put the remote panel at the left side of the video.
    Left,
    /// Hide the remote panel.
    Hidden,
}

impl PanelSide {
    /// Return the next side in the cycle: right, left, hidden, right.
    pub fn next(self) -> Self {
        match self {
            Self::Right => Self::Left,
            Self::Left => Self::Hidden,
            Self::Hidden => Self::Right,
        }
    }

    /// Return `true` when the window shows the remote panel at this side.
    pub fn is_shown(self) -> bool {
        self != Self::Hidden
    }

    /// Return the side after the user hides or shows the remote panel.
    ///
    /// A shown panel becomes hidden. A hidden panel comes back at `last_shown`,
    /// or at the right side when `last_shown` is also hidden.
    pub fn toggled(self, last_shown: Self) -> Self {
        match (self, last_shown) {
            (Self::Hidden, Self::Hidden) => Self::Right,
            (Self::Hidden, side) => side,
            (Self::Right | Self::Left, _) => Self::Hidden,
        }
    }

    /// Return the lowercase name of this side.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Left => "left",
            Self::Hidden => "hidden",
        }
    }
}

impl FromStr for PanelSide {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.eq_ignore_ascii_case("right") {
            Ok(Self::Right)
        } else if s.eq_ignore_ascii_case("left") {
            Ok(Self::Left)
        } else if s.eq_ignore_ascii_case("hidden") {
            Ok(Self::Hidden)
        } else {
            Err(PANEL_SIDE_ERROR.to_owned())
        }
    }
}

/// The default width of the remote panel in logical points.
pub const PANEL_WIDTH: f32 = 228.0;
/// The compact width of the remote panel below [`COMPACT_WIDTH_THRESHOLD`].
pub const PANEL_WIDTH_COMPACT: f32 = 200.0;
/// The window width breakpoint in logical points between compact and comfortable layouts.
pub const COMPACT_WIDTH_THRESHOLD: f32 = 900.0;
/// The height of the status line in logical points.
pub const STATUS_HEIGHT: f32 = 36.0;
/// The default size of the video area in logical points.
pub const VIDEO_DEFAULT: [f32; 2] = [1280.0, 720.0];
/// The smallest permitted inner size of the window.
pub const MIN_WINDOW: [f32; 2] = [640.0, 400.0];
/// The largest permitted inner size of the window.
pub const MAX_WINDOW: [f32; 2] = [7680.0, 4320.0];

/// Return the largest rectangle with the aspect of `width` x `height`, centered in `area`.
///
/// A zero width or height uses 16:9.
pub fn fit_aspect(area: Rect, width: u32, height: u32) -> Rect {
    let area_w = area.width().max(0.0);
    let area_h = area.height().max(0.0);
    if area_w == 0.0 || area_h == 0.0 {
        return Rect::from_min_size(pos2(area.min.x, area.min.y), vec2(0.0, 0.0));
    }

    let (target_w, target_h) = if width == 0 || height == 0 {
        (16.0_f64, 9.0_f64)
    } else {
        (f64::from(width), f64::from(height))
    };
    let aspect = target_w / target_h;
    let aw = f64::from(area_w);
    let ah = f64::from(area_h);

    let (fit_w, fit_h) = if aw / ah > aspect {
        (ah * aspect, ah)
    } else {
        (aw, aw / aspect)
    };
    let fit_w = fit_w as f32;
    let fit_h = fit_h as f32;
    let min = pos2(
        area.min.x + (area_w - fit_w) * 0.5,
        area.min.y + (area_h - fit_h) * 0.5,
    );
    Rect::from_min_size(min, vec2(fit_w, fit_h))
}

/// Parse `<width>x<height>`, for example `1280x720`.
///
/// The value must be in `MIN_WINDOW..=MAX_WINDOW`.
pub fn parse_window_size(text: &str) -> Result<[f32; 2], String> {
    let (w_str, h_str) = text
        .split_once(['x', 'X'])
        .ok_or_else(|| SIZE_FORM_ERROR.to_owned())?;
    let width = parse_unsigned(w_str)?;
    let height = parse_unsigned(h_str)?;
    let w = width as f32;
    let h = height as f32;
    if !(MIN_WINDOW[0]..=MAX_WINDOW[0]).contains(&w)
        || !(MIN_WINDOW[1]..=MAX_WINDOW[1]).contains(&h)
    {
        return Err(SIZE_RANGE_ERROR.to_owned());
    }
    Ok([w, h])
}

fn parse_unsigned(text: &str) -> Result<u32, String> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SIZE_FORM_ERROR.to_owned());
    }
    text.parse::<u32>().map_err(|_| SIZE_RANGE_ERROR.to_owned())
}

/// Parse `<x>,<y>`, for example `100,50`.
///
/// Negative values are permitted for a display at the left of the main display.
pub fn parse_position(text: &str) -> Result<[f32; 2], String> {
    let (x_str, y_str) = text
        .split_once(',')
        .ok_or_else(|| POSITION_FORM_ERROR.to_owned())?;
    let x = x_str
        .parse::<i32>()
        .map_err(|_| POSITION_FORM_ERROR.to_owned())?;
    let y = y_str
        .parse::<i32>()
        .map_err(|_| POSITION_FORM_ERROR.to_owned())?;
    Ok([x as f32, y as f32])
}

/// Return `true` when `viewport_width` uses the compact layout tier.
pub fn is_compact_width(viewport_width: f32) -> bool {
    viewport_width.is_finite() && viewport_width < COMPACT_WIDTH_THRESHOLD
}

/// Return the remote panel width for `viewport_width` in logical points.
pub fn inspector_width(viewport_width: f32) -> f32 {
    if is_compact_width(viewport_width) {
        PANEL_WIDTH_COMPACT
    } else {
        PANEL_WIDTH
    }
}

/// Return the normalized UV rectangle and active size (`[width, height]`)
/// for a crop of `active` inside a texture with `frame_size`.
///
/// An empty or out-of-bounds area falls back to the full texture.
pub fn active_area_uv(frame_size: [u32; 2], active: rv_engine::frame::Rect) -> (Rect, [u32; 2]) {
    let full_uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    let [fw, fh] = frame_size;
    if fw == 0 || fh == 0 || active.width == 0 || active.height == 0 {
        return (full_uv, frame_size);
    }
    if active.x >= fw || active.y >= fh {
        return (full_uv, frame_size);
    }
    let x1 = active.x.saturating_add(active.width).min(fw);
    let y1 = active.y.saturating_add(active.height).min(fh);
    let cw = x1 - active.x;
    let ch = y1 - active.y;
    if cw == 0 || ch == 0 {
        return (full_uv, frame_size);
    }
    let uv = Rect::from_min_max(
        pos2(active.x as f32 / fw as f32, active.y as f32 / fh as f32),
        pos2(x1 as f32 / fw as f32, y1 as f32 / fh as f32),
    );
    (uv, [cw, ch])
}

/// Return the default inner size for `VIDEO_DEFAULT`, the panel, and the status line.
///
/// The panel width is absent when `side` is `PanelSide::Hidden`.
pub fn default_window_size(side: PanelSide) -> [f32; 2] {
    let panel = match side {
        PanelSide::Right | PanelSide::Left => PANEL_WIDTH,
        PanelSide::Hidden => 0.0,
    };
    [VIDEO_DEFAULT[0] + panel, VIDEO_DEFAULT[1] + STATUS_HEIGHT]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_rect_close(actual: Rect, expected: Rect) {
        let eps = 1e-3;
        assert!(
            (actual.min.x - expected.min.x).abs() <= eps,
            "min.x: got {}, expected {}",
            actual.min.x,
            expected.min.x
        );
        assert!(
            (actual.min.y - expected.min.y).abs() <= eps,
            "min.y: got {}, expected {}",
            actual.min.y,
            expected.min.y
        );
        assert!(
            (actual.width() - expected.width()).abs() <= eps,
            "width: got {}, expected {}",
            actual.width(),
            expected.width()
        );
        assert!(
            (actual.height() - expected.height()).abs() <= eps,
            "height: got {}, expected {}",
            actual.height(),
            expected.height()
        );
    }

    #[test]
    fn fit_aspect_wide_area() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(2000.0, 720.0));
        let fitted = fit_aspect(area, 16, 9);
        let expected = Rect::from_min_size(pos2(360.0, 0.0), vec2(1280.0, 720.0));
        assert_rect_close(fitted, expected);
    }

    #[test]
    fn fit_aspect_tall_area() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 2000.0));
        let fitted = fit_aspect(area, 16, 9);
        let expected = Rect::from_min_size(pos2(0.0, 640.0), vec2(1280.0, 720.0));
        assert_rect_close(fitted, expected);
    }

    #[test]
    fn fit_aspect_zero_size_uses_16_9() {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(2000.0, 720.0));
        let expected = Rect::from_min_size(pos2(370.0, 20.0), vec2(1280.0, 720.0));
        assert_rect_close(fit_aspect(area, 0, 720), expected);
        assert_rect_close(fit_aspect(area, 1280, 0), expected);
        assert_rect_close(fit_aspect(area, 0, 0), expected);
    }

    #[test]
    fn fit_aspect_frame_size() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 600.0));
        let fitted = fit_aspect(area, 1920, 1080);
        let expected = Rect::from_min_size(pos2(0.0, 30.0), vec2(960.0, 540.0));
        assert_rect_close(fitted, expected);
    }

    #[test]
    fn parse_window_size_values() {
        assert_eq!(parse_window_size("1280x720"), Ok([1280.0, 720.0]));
        assert_eq!(parse_window_size("1280X720"), Ok([1280.0, 720.0]));
        assert_eq!(parse_window_size("640x400"), Ok(MIN_WINDOW));
        assert_eq!(parse_window_size("7680x4320"), Ok(MAX_WINDOW));

        assert_eq!(parse_window_size("10x10"), Err(SIZE_RANGE_ERROR.to_owned()));
        assert_eq!(
            parse_window_size("99999x720"),
            Err(SIZE_RANGE_ERROR.to_owned())
        );
        for bad in ["x720", "1280x", "abc", "1280 x 720", "+1280x720"] {
            assert_eq!(parse_window_size(bad), Err(SIZE_FORM_ERROR.to_owned()));
        }
    }

    #[test]
    fn parse_position_values() {
        assert_eq!(parse_position("100,50"), Ok([100.0, 50.0]));
        assert_eq!(parse_position("-1920,0"), Ok([-1920.0, 0.0]));
        for bad in ["100", "a,b", "100, 50", "100,50,0"] {
            assert_eq!(parse_position(bad), Err(POSITION_FORM_ERROR.to_owned()));
        }
    }

    #[test]
    fn panel_side_parse_and_next() {
        assert_eq!(PanelSide::default(), PanelSide::Right);
        for (text, expected) in [
            ("right", PanelSide::Right),
            ("RIGHT", PanelSide::Right),
            ("Right", PanelSide::Right),
            ("left", PanelSide::Left),
            ("LEFT", PanelSide::Left),
            ("Left", PanelSide::Left),
            ("hidden", PanelSide::Hidden),
            ("HIDDEN", PanelSide::Hidden),
            ("Hidden", PanelSide::Hidden),
        ] {
            assert_eq!(PanelSide::from_str(text), Ok(expected));
        }
        assert_eq!(PanelSide::from_str("up"), Err(PANEL_SIDE_ERROR.to_owned()));
        assert_eq!(PanelSide::Right.as_str(), "right");
        assert_eq!(PanelSide::Left.as_str(), "left");
        assert_eq!(PanelSide::Hidden.as_str(), "hidden");
        assert_eq!(PanelSide::Right.next(), PanelSide::Left);
        assert_eq!(PanelSide::Left.next(), PanelSide::Hidden);
        assert_eq!(PanelSide::Hidden.next(), PanelSide::Right);
    }

    #[test]
    fn panel_side_toggle_hides_and_restores_the_last_side() {
        assert!(PanelSide::Right.is_shown());
        assert!(PanelSide::Left.is_shown());
        assert!(!PanelSide::Hidden.is_shown());
        for last in [PanelSide::Right, PanelSide::Left, PanelSide::Hidden] {
            assert_eq!(PanelSide::Right.toggled(last), PanelSide::Hidden);
            assert_eq!(PanelSide::Left.toggled(last), PanelSide::Hidden);
        }
        assert_eq!(
            PanelSide::Hidden.toggled(PanelSide::Right),
            PanelSide::Right
        );
        assert_eq!(PanelSide::Hidden.toggled(PanelSide::Left), PanelSide::Left);
        assert_eq!(
            PanelSide::Hidden.toggled(PanelSide::Hidden),
            PanelSide::Right
        );
    }

    #[test]
    fn default_window_size_values() {
        assert_eq!(default_window_size(PanelSide::Right), [1508.0, 756.0]);
        assert_eq!(default_window_size(PanelSide::Left), [1508.0, 756.0]);
        assert_eq!(default_window_size(PanelSide::Hidden), [1280.0, 756.0]);
    }

    #[test]
    fn active_area_uv_crops_and_falls_back_cleanly() {
        let ui_rect = rv_engine::frame::Rect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        };
        let (uv, size) = active_area_uv([1920, 1080], ui_rect);
        assert_eq!(size, [1280, 720]);
        assert_rect_close(
            uv,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0 / 1920.0, 720.0 / 1080.0)),
        );

        let full_rect = rv_engine::frame::Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let (uv, size) = active_area_uv([1920, 1080], full_rect);
        assert_eq!(size, [1920, 1080]);
        assert_rect_close(uv, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)));

        let offset = rv_engine::frame::Rect {
            x: 320,
            y: 180,
            width: 640,
            height: 360,
        };
        let (uv, size) = active_area_uv([1280, 720], offset);
        assert_eq!(size, [640, 360]);
        assert_rect_close(uv, Rect::from_min_max(pos2(0.25, 0.25), pos2(0.75, 0.75)));

        let clamped = rv_engine::frame::Rect {
            x: 1000,
            y: 500,
            width: 1000,
            height: 1000,
        };
        let (uv, size) = active_area_uv([1280, 720], clamped);
        assert_eq!(size, [280, 220]);
        assert_rect_close(
            uv,
            Rect::from_min_max(pos2(1000.0 / 1280.0, 500.0 / 720.0), pos2(1.0, 1.0)),
        );

        let full_uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        for (frame_size, bad) in [
            ([0, 1080], ui_rect),
            ([1920, 0], ui_rect),
            (
                [1920, 1080],
                rv_engine::frame::Rect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 720,
                },
            ),
            (
                [1920, 1080],
                rv_engine::frame::Rect {
                    x: 1920,
                    y: 0,
                    width: 100,
                    height: 100,
                },
            ),
        ] {
            let (uv, size) = active_area_uv(frame_size, bad);
            assert_eq!(size, frame_size);
            assert_rect_close(uv, full_uv);
        }
    }

    #[test]
    fn responsive_inspector_width_follows_breakpoint() {
        assert!(is_compact_width(640.0));
        assert!(is_compact_width(899.5));
        assert!(!is_compact_width(900.0));
        assert!(!is_compact_width(1508.0));
        assert!(!is_compact_width(f32::NAN));
        assert!(!is_compact_width(f32::INFINITY));

        assert_eq!(inspector_width(640.0), PANEL_WIDTH_COMPACT);
        assert_eq!(inspector_width(899.0), PANEL_WIDTH_COMPACT);
        assert_eq!(inspector_width(900.0), PANEL_WIDTH);
        assert_eq!(inspector_width(1508.0), PANEL_WIDTH);
        assert_eq!(inspector_width(f32::NAN), PANEL_WIDTH);
    }
}
