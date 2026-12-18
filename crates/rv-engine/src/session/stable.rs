//! Luma difference rule for stable picture waits.

use rv_decode::{Frame, Rect};

/// Minimum absolute luma difference for a sampled pixel to count as changed.
pub(crate) const LUMA_CHANGE_MIN: u8 = 48;

/// Return the fraction of sampled luma values inside `area` that differ by more than
/// [`LUMA_CHANGE_MIN`].
///
/// The grid samples each second column of each second row in the `y` plane inside `area`,
/// clamped to the frame bounds. Frames with a different size return `1.0`. An empty area
/// or a frame of size zero returns `0.0`.
pub(crate) fn luma_changed_fraction(a: &Frame, b: &Frame, area: Rect) -> f64 {
    if a.width != b.width || a.height != b.height {
        return 1.0;
    }
    if a.width == 0 || a.height == 0 {
        return 0.0;
    }

    let width = a.width as usize;
    let height = a.height as usize;
    let expected = width.saturating_mul(height);
    if a.y.len() < expected || b.y.len() < expected {
        return 1.0;
    }

    let x0 = (area.x as usize).min(width);
    let y0 = (area.y as usize).min(height);
    let x1 = (area.x.saturating_add(area.width) as usize).min(width);
    let y1 = (area.y.saturating_add(area.height) as usize).min(height);
    if x0 >= x1 || y0 >= y1 {
        return 0.0;
    }

    let mut samples: u64 = 0;
    let mut changed: u64 = 0;
    for row in (y0..y1).step_by(2) {
        let row_start = row * width;
        let row_a = &a.y[row_start..row_start + width];
        let row_b = &b.y[row_start..row_start + width];
        for col in (x0..x1).step_by(2) {
            samples += 1;
            if row_a[col].abs_diff(row_b[col]) > LUMA_CHANGE_MIN {
                changed += 1;
            }
        }
    }

    changed as f64 / samples as f64
}

#[cfg(test)]
mod tests {
    use rv_decode::{ColorSpec, Frame, Rect};

    use super::{LUMA_CHANGE_MIN, luma_changed_fraction};

    fn solid_frame(width: u32, height: u32, luma: u8) -> Frame {
        let chroma_len = (width.div_ceil(2) as usize) * (height.div_ceil(2) as usize);
        Frame {
            width,
            height,
            y: vec![luma; (width as usize) * (height as usize)],
            u: vec![128; chroma_len],
            v: vec![128; chroma_len],
            color: ColorSpec::default(),
        }
    }

    fn full_rect(frame: &Frame) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: frame.width,
            height: frame.height,
        }
    }

    #[test]
    fn equal_and_empty_areas_return_zero() {
        let a = solid_frame(8, 8, 100);
        let b = solid_frame(8, 8, 100);
        assert_eq!(luma_changed_fraction(&a, &b, full_rect(&a)), 0.0);

        let empty_area = Rect {
            x: 2,
            y: 2,
            width: 0,
            height: 4,
        };
        assert_eq!(luma_changed_fraction(&a, &b, empty_area), 0.0);

        let out_of_bounds = Rect {
            x: 10,
            y: 10,
            width: 4,
            height: 4,
        };
        assert_eq!(luma_changed_fraction(&a, &b, out_of_bounds), 0.0);

        let empty_a = solid_frame(0, 0, 0);
        let empty_b = solid_frame(0, 0, 0);
        assert_eq!(
            luma_changed_fraction(&empty_a, &empty_b, full_rect(&empty_a)),
            0.0
        );
    }

    #[test]
    fn different_sizes_return_one() {
        let a = solid_frame(4, 4, 100);
        let b = solid_frame(6, 4, 100);
        assert_eq!(luma_changed_fraction(&a, &b, full_rect(&a)), 1.0);
    }

    #[test]
    fn threshold_counts_above_forty_eight_only() {
        let a = solid_frame(4, 4, 100);
        let mut b = solid_frame(4, 4, 100);
        b.y[0] = 100 + LUMA_CHANGE_MIN;
        assert_eq!(luma_changed_fraction(&a, &b, full_rect(&a)), 0.0);

        b.y[0] = 100 + LUMA_CHANGE_MIN + 1;
        assert_eq!(luma_changed_fraction(&a, &b, full_rect(&a)), 0.25);
    }

    #[test]
    fn change_outside_area_does_not_count() {
        let a = solid_frame(8, 8, 50);
        let mut b = solid_frame(8, 8, 50);
        // Change a pixel in the bottom-right corner outside the top-left 4x4 area.
        b.y[6 * 8 + 6] = 200;
        let top_left = Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        };
        assert_eq!(luma_changed_fraction(&a, &b, top_left), 0.0);
        assert!(luma_changed_fraction(&a, &b, full_rect(&a)) > 0.0);
    }

    #[test]
    fn active_area_1280x720_gives_higher_fraction_than_full_1080p() {
        let mut a = solid_frame(1920, 1080, 16);
        for row in 0..720 {
            let start = row * 1920;
            a.y[start..start + 1280].fill(100);
        }
        let mut b = a.clone();
        for row in 0..100 {
            let start = row * 1920;
            b.y[start..start + 200].fill(200);
        }

        let ui_area = Rect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        };
        let ui_fraction = luma_changed_fraction(&a, &b, ui_area);
        let full_fraction = luma_changed_fraction(&a, &b, full_rect(&a));
        assert!(
            ui_fraction > full_fraction,
            "ui={ui_fraction}, full={full_fraction}"
        );
    }
}
