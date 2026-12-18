//! Exact integer area-filter downscale for [`RgbaImage`].

use crate::color::RgbaImage;
use crate::error::{DecodeError, DecodeErrorKind};

struct AxisSpan {
    start: usize,
    offset: usize,
    len: usize,
}

struct AxisTable {
    spans: Vec<AxisSpan>,
    weights: Vec<u64>,
}

fn build_axis(src_n: usize, dst_n: usize) -> AxisTable {
    let mut spans = Vec::with_capacity(dst_n);
    let mut weights = Vec::with_capacity(src_n + dst_n);
    for j in 0..dst_n {
        let lo = j * src_n;
        let hi = lo + src_n;
        let start = lo / dst_n;
        let end = hi.div_ceil(dst_n);
        let offset = weights.len();
        for i in start..end {
            let s_lo = i * dst_n;
            let s_hi = s_lo + dst_n;
            let overlap = hi.min(s_hi) - lo.max(s_lo);
            weights.push(overlap as u64);
        }
        spans.push(AxisSpan {
            start,
            offset,
            len: end - start,
        });
    }
    AxisTable { spans, weights }
}

/// Downscale `image` to `width` pixels wide with an exact area filter.
///
/// Compute the output height as `round(image.height * width / image.width)`, at least `1`.
/// Keep alpha at `255`. Return a copy when `width == image.width`.
///
/// # Errors
///
/// Return [`DecodeErrorKind::Unsupported`] if `width` is `0`, if `width` is above `image.width`,
/// if the image is empty, or if `image.data` is too short.
pub fn downscale(image: &RgbaImage, width: u32) -> Result<RgbaImage, DecodeError> {
    if image.width == 0 || image.height == 0 {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            "Input image must have positive width and height.",
        ));
    }
    if width == 0 || width > image.width {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            format!("Target width {width} must be in 1 to {}.", image.width),
        ));
    }

    let src_w = image.width as usize;
    let src_h = image.height as usize;
    let expected_len = src_w
        .checked_mul(src_h)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| DecodeError::new(DecodeErrorKind::Unsupported, "Image size overflow."))?;
    if image.data.len() < expected_len {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            "Input image buffer is too short.",
        ));
    }

    if width == image.width {
        return Ok(image.clone());
    }

    let out_h_u64 = ((u64::from(image.height) * u64::from(width) + u64::from(image.width) / 2)
        / u64::from(image.width))
    .max(1);
    let height = u32::try_from(out_h_u64)
        .map_err(|_| DecodeError::new(DecodeErrorKind::Unsupported, "Output height overflow."))?;

    let dst_w = width as usize;
    let dst_h = height as usize;
    let total_weight = (src_w as u64)
        .checked_mul(src_h as u64)
        .ok_or_else(|| DecodeError::new(DecodeErrorKind::Unsupported, "Scale weight overflow."))?;
    if total_weight.checked_mul(255).is_none() {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            "Scale accumulator overflow.",
        ));
    }
    let half = total_weight / 2;

    let x_table = build_axis(src_w, dst_w);
    let y_table = build_axis(src_h, dst_h);

    let out_len = dst_w
        .checked_mul(dst_h)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| {
            DecodeError::new(DecodeErrorKind::Unsupported, "Output image size overflow.")
        })?;
    let mut data = vec![0u8; out_len];
    let mut acc = vec![0u64; dst_w * 3];
    let src_row_bytes = src_w * 4;

    for (oy, out_row) in data.chunks_exact_mut(dst_w * 4).enumerate() {
        acc.fill(0);
        let y_span = &y_table.spans[oy];
        let y_weights = &y_table.weights[y_span.offset..y_span.offset + y_span.len];
        for (dy, &wy) in y_weights.iter().enumerate() {
            let sy = y_span.start + dy;
            let src_row = &image.data[sy * src_row_bytes..(sy + 1) * src_row_bytes];
            for (ox, acc_px) in acc.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let x_span = &x_table.spans[ox];
                let x_weights = &x_table.weights[x_span.offset..x_span.offset + x_span.len];
                let mut hr = 0u64;
                let mut hg = 0u64;
                let mut hb = 0u64;
                let base = x_span.start * 4;
                for (dx, &wx) in x_weights.iter().enumerate() {
                    let px = &src_row[base + dx * 4..base + dx * 4 + 3];
                    hr += u64::from(px[0]) * wx;
                    hg += u64::from(px[1]) * wx;
                    hb += u64::from(px[2]) * wx;
                }
                acc_px[0] += hr * wy;
                acc_px[1] += hg * wy;
                acc_px[2] += hb * wy;
            }
        }

        for (out_px, acc_px) in out_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(acc.as_chunks::<3>().0.iter())
        {
            out_px[0] = ((acc_px[0] + half) / total_weight) as u8;
            out_px[1] = ((acc_px[1] + half) / total_weight) as u8;
            out_px[2] = ((acc_px[2] + half) / total_weight) as u8;
            out_px[3] = 255;
        }
    }

    Ok(RgbaImage {
        width,
        height,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, rgba: [u8; 4]) -> RgbaImage {
        let mut data = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            data.extend_from_slice(&rgba);
        }
        RgbaImage {
            width,
            height,
            data,
        }
    }

    #[test]
    fn rejects_zero_and_larger_width_and_copies_same_width() {
        let img = solid(4, 2, [10, 20, 30, 255]);
        assert_eq!(
            downscale(&img, 0).unwrap_err().kind(),
            DecodeErrorKind::Unsupported
        );
        assert_eq!(
            downscale(&img, 5).unwrap_err().kind(),
            DecodeErrorKind::Unsupported
        );
        assert_eq!(downscale(&img, 4).expect("copy"), img);
    }

    #[test]
    fn four_by_two_to_two_averages_blocks() {
        let mut data = Vec::new();
        let rows = [
            [
                [10, 0, 0, 255],
                [30, 0, 0, 255],
                [100, 0, 0, 255],
                [140, 0, 0, 255],
            ],
            [
                [50, 0, 0, 255],
                [70, 0, 0, 255],
                [180, 0, 0, 255],
                [220, 0, 0, 255],
            ],
        ];
        for row in rows {
            for px in row {
                data.extend_from_slice(&px);
            }
        }
        let img = RgbaImage {
            width: 4,
            height: 2,
            data,
        };
        let out = downscale(&img, 2).expect("downscale");
        assert_eq!((out.width, out.height), (2, 1));
        assert_eq!(&out.data[0..4], &[40, 0, 0, 255]);
        assert_eq!(&out.data[4..8], &[160, 0, 0, 255]);
    }

    #[test]
    fn aspect_ratio_1280x720_to_960x540() {
        let img = solid(1280, 720, [77, 133, 211, 255]);
        let out = downscale(&img, 960).expect("downscale");
        assert_eq!((out.width, out.height), (960, 540));
        assert!(
            out.data
                .as_chunks::<4>()
                .0
                .iter()
                .all(|&px| px == [77, 133, 211, 255])
        );
    }

    #[test]
    fn three_by_one_to_two_uses_weighted_means() {
        let img = RgbaImage {
            width: 3,
            height: 1,
            data: vec![
                30, 60, 90, 255, // p0
                120, 150, 180, 255, // p1
                210, 240, 0, 255, // p2
            ],
        };
        let out = downscale(&img, 2).expect("downscale");
        assert_eq!((out.width, out.height), (2, 1));
        assert_eq!(&out.data[0..4], &[60, 90, 120, 255]);
        assert_eq!(&out.data[4..8], &[180, 210, 60, 255]);
    }
}
