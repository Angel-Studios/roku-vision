//! Active picture area detection for decoded I420 frames.

use crate::frame::Frame;

/// Axis-aligned pixel rectangle inside a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    /// Left edge in pixels.
    pub x: u32,
    /// Top edge in pixels.
    pub y: u32,
    /// Rectangle width in pixels.
    pub width: u32,
    /// Rectangle height in pixels.
    pub height: u32,
}

/// Rule that selected an [`ActiveArea`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AreaRule {
    /// The full frame holds the picture.
    Full,
    /// The picture sits in the top-left 1280 x 720 UI area.
    Ui1280x720,
    /// Every luma sample in the frame is at or below [`BLACK_LUMA_MAX`].
    Blank,
}

impl AreaRule {
    /// Return the `snake_case` name of this rule.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Ui1280x720 => "ui_1280x720",
            Self::Blank => "blank",
        }
    }
}

/// Detected active picture area and the rule that chose it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveArea {
    /// Selected pixel rectangle.
    pub rect: Rect,
    /// Rule that produced `rect`.
    pub rule: AreaRule,
}

/// Maximum luma sample value treated as black (limited-range black is 16).
pub const BLACK_LUMA_MAX: u8 = 24;

/// Known top-left UI areas checked before [`AreaRule::Full`].
pub const UI_AREAS: [(AreaRule, u32, u32); 1] = [(AreaRule::Ui1280x720, 1280, 720)];

/// Find the active picture area of `frame`.
///
/// Check [`AreaRule::Blank`] first, then each smaller entry of [`UI_AREAS`], then
/// [`AreaRule::Full`]. Each scan stops at the first sample above [`BLACK_LUMA_MAX`].
#[must_use]
pub fn detect_active_area(frame: &Frame) -> ActiveArea {
    let full = Rect {
        x: 0,
        y: 0,
        width: frame.width,
        height: frame.height,
    };

    let Ok(fw) = usize::try_from(frame.width) else {
        return ActiveArea {
            rect: full,
            rule: AreaRule::Full,
        };
    };
    let Ok(fh) = usize::try_from(frame.height) else {
        return ActiveArea {
            rect: full,
            rule: AreaRule::Full,
        };
    };
    let Some(total) = fw.checked_mul(fh) else {
        return ActiveArea {
            rect: full,
            rule: AreaRule::Full,
        };
    };
    if frame.y.len() < total {
        return ActiveArea {
            rect: full,
            rule: AreaRule::Full,
        };
    }

    let luma = &frame.y[..total];
    if luma.iter().all(|&sample| sample <= BLACK_LUMA_MAX) {
        return ActiveArea {
            rect: full,
            rule: AreaRule::Blank,
        };
    }

    for (rule, area_w, area_h) in UI_AREAS {
        if area_w > frame.width
            || area_h > frame.height
            || (area_w == frame.width && area_h == frame.height)
        {
            continue;
        }
        let aw = area_w as usize;
        let ah = area_h as usize;
        if outside_is_black(luma, fw, aw, ah) {
            return ActiveArea {
                rect: Rect {
                    x: 0,
                    y: 0,
                    width: area_w,
                    height: area_h,
                },
                rule,
            };
        }
    }

    ActiveArea {
        rect: full,
        rule: AreaRule::Full,
    }
}

fn outside_is_black(luma: &[u8], frame_w: usize, area_w: usize, area_h: usize) -> bool {
    let top_rows_bytes = area_h * frame_w;
    for row in luma[..top_rows_bytes].chunks_exact(frame_w) {
        if row[area_w..].iter().any(|&sample| sample > BLACK_LUMA_MAX) {
            return false;
        }
    }
    luma[top_rows_bytes..]
        .iter()
        .all(|&sample| sample <= BLACK_LUMA_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::ColorSpec;

    fn make_frame(width: u32, height: u32, fill: u8) -> Frame {
        Frame {
            width,
            height,
            y: vec![fill; (width * height) as usize],
            u: vec![128; (width.div_ceil(2) * height.div_ceil(2)) as usize],
            v: vec![128; (width.div_ceil(2) * height.div_ceil(2)) as usize],
            color: ColorSpec::default(),
        }
    }

    #[test]
    fn black_frame_gives_blank() {
        let frame = make_frame(1920, 1080, 16);
        let area = detect_active_area(&frame);
        assert_eq!(area.rule, AreaRule::Blank);
        assert_eq!(area.rule.as_str(), "blank");
        assert_eq!(
            area.rect,
            Rect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            }
        );
    }

    #[test]
    fn top_left_ui_area_and_bright_outside_checks() {
        let mut frame = make_frame(1920, 1080, 16);
        frame.y[100 * 1920 + 200] = 200;

        let area = detect_active_area(&frame);
        assert_eq!(area.rule, AreaRule::Ui1280x720);
        assert_eq!(area.rule.as_str(), "ui_1280x720");
        assert_eq!(
            area.rect,
            Rect {
                x: 0,
                y: 0,
                width: 1280,
                height: 720,
            }
        );

        // Threshold at BLACK_LUMA_MAX outside stays Ui1280x720.
        frame.y[900 * 1920 + 1500] = BLACK_LUMA_MAX;
        assert_eq!(detect_active_area(&frame).rule, AreaRule::Ui1280x720);

        // BLACK_LUMA_MAX + 1 at (1500, 900) gives Full.
        frame.y[900 * 1920 + 1500] = BLACK_LUMA_MAX + 1;
        assert_eq!(detect_active_area(&frame).rule, AreaRule::Full);

        // Reset (1500, 900), test boundary pixel (1280, 0).
        frame.y[900 * 1920 + 1500] = 16;
        frame.y[1280] = BLACK_LUMA_MAX + 1;
        assert_eq!(detect_active_area(&frame).rule, AreaRule::Full);
    }

    #[test]
    fn exact_1280x720_frame_gives_full() {
        let mut frame = make_frame(1280, 720, 16);
        frame.y[10] = 200;
        let area = detect_active_area(&frame);
        assert_eq!(area.rule, AreaRule::Full);
        assert_eq!(area.rule.as_str(), "full");
        assert_eq!(
            area.rect,
            Rect {
                x: 0,
                y: 0,
                width: 1280,
                height: 720,
            }
        );
    }
}
