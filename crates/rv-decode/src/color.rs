//! Fixed-point I420 to RGBA color conversion.

use std::fmt::{self, Write as _};

use md5::{Digest, Md5};

use crate::area::Rect;
use crate::error::{DecodeError, DecodeErrorKind};
use crate::frame::{ColorSpec, Frame, Matrix, Range};

const SHIFT: i32 = 13;
const HALF: i32 = 1 << (SHIFT - 1);

/// Packed 8-bit RGBA image (4 bytes per pixel, alpha 255).
#[derive(Clone, PartialEq, Eq)]
pub struct RgbaImage {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Packed RGBA bytes (`width * height * 4`).
    pub data: Vec<u8>,
}

impl RgbaImage {
    /// Compute the MD5 of `data` as lowercase hex.
    #[must_use]
    pub fn md5_hex(&self) -> String {
        let digest = Md5::digest(&self.data);
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    }
}

impl fmt::Debug for RgbaImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RgbaImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

#[derive(Clone, Copy)]
struct Coeffs {
    y_offset: i32,
    y_scale: i32,
    r_cr: i32,
    g_cb: i32,
    g_cr: i32,
    b_cb: i32,
}

const fn coeffs_for(color: ColorSpec) -> Coeffs {
    match (color.matrix, color.range) {
        // Scale 2^13 = 8192; limited range: Y' = (Y - 16) * 255 / 219, C' = (C - 128) * 255 / 224.
        (Matrix::Bt709, Range::Limited) => Coeffs {
            y_offset: 16,
            y_scale: 9539,
            r_cr: 14686,
            g_cb: -1747,
            g_cr: -4365,
            b_cb: 17305,
        },
        (Matrix::Bt601, Range::Limited) => Coeffs {
            y_offset: 16,
            y_scale: 9539,
            r_cr: 13075,
            g_cb: -3209,
            g_cr: -6659,
            b_cb: 16525,
        },
        (Matrix::Bt709, Range::Full) => Coeffs {
            y_offset: 0,
            y_scale: 8192,
            r_cr: 12901,
            g_cb: -1534,
            g_cr: -3835,
            b_cb: 15201,
        },
        (Matrix::Bt601, Range::Full) => Coeffs {
            y_offset: 0,
            y_scale: 8192,
            r_cr: 11485,
            g_cb: -2819,
            g_cr: -5850,
            b_cb: 14516,
        },
    }
}

#[inline]
fn clamp_u8(val: i32) -> u8 {
    ((val + HALF) >> SHIFT).clamp(0, 255) as u8
}

/// Convert `area` of an I420 `frame` into an [`RgbaImage`].
///
/// Sample chroma at `(fx / 2, fy / 2)` for frame pixel `(fx, fy)`. Set alpha to `255`.
///
/// # Errors
///
/// Return [`DecodeErrorKind::Unsupported`] if `area` is empty, lies outside `frame`, or if a
/// plane slice of `frame` is too short.
pub fn i420_to_rgba(frame: &Frame, area: Rect) -> Result<RgbaImage, DecodeError> {
    if area.width == 0 || area.height == 0 {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            "Convert area must have positive width and height.",
        ));
    }
    let end_x = area
        .x
        .checked_add(area.width)
        .filter(|&end| end <= frame.width)
        .ok_or_else(|| {
            DecodeError::new(
                DecodeErrorKind::Unsupported,
                "Convert area lies outside the frame width.",
            )
        })?;
    let end_y = area
        .y
        .checked_add(area.height)
        .filter(|&end| end <= frame.height)
        .ok_or_else(|| {
            DecodeError::new(
                DecodeErrorKind::Unsupported,
                "Convert area lies outside the frame height.",
            )
        })?;

    let fw = frame.width as usize;
    let fh = frame.height as usize;
    let (cw_u32, ch_u32) = frame.chroma_size();
    let cw = cw_u32 as usize;
    let ch = ch_u32 as usize;
    let y_need = fw
        .checked_mul(fh)
        .ok_or_else(|| DecodeError::new(DecodeErrorKind::Unsupported, "Frame size overflow."))?;
    let c_need = cw
        .checked_mul(ch)
        .ok_or_else(|| DecodeError::new(DecodeErrorKind::Unsupported, "Chroma size overflow."))?;
    if frame.y.len() < y_need || frame.u.len() < c_need || frame.v.len() < c_need {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            "Frame plane slice is too short.",
        ));
    }

    let ax = area.x as usize;
    let ay = area.y as usize;
    let aw = area.width as usize;
    let ah = area.height as usize;
    let out_len = aw
        .checked_mul(ah)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| {
            DecodeError::new(DecodeErrorKind::Unsupported, "Output image size overflow.")
        })?;

    let c = coeffs_for(frame.color);
    let cx_start = ax / 2;
    let cx_end = (end_x as usize - 1) / 2 + 1;
    let row_bytes = aw * 4;
    let odd_start = !ax.is_multiple_of(2);

    let mut data = vec![0u8; out_len];
    for (dy, out_row) in data.chunks_exact_mut(row_bytes).enumerate() {
        let fy = ay + dy;
        let cy = fy / 2;
        let y_row = &frame.y[fy * fw + ax..fy * fw + end_x as usize];
        let u_row = &frame.u[cy * cw + cx_start..cy * cw + cx_end];
        let v_row = &frame.v[cy * cw + cx_start..cy * cw + cx_end];

        let (y_rem, u_rem, v_rem, out_rem) = if odd_start {
            let yv = (i32::from(y_row[0]) - c.y_offset) * c.y_scale;
            let cb = i32::from(u_row[0]) - 128;
            let cr = i32::from(v_row[0]) - 128;
            out_row[0] = clamp_u8(yv + c.r_cr * cr);
            out_row[1] = clamp_u8(yv + c.g_cb * cb + c.g_cr * cr);
            out_row[2] = clamp_u8(yv + c.b_cb * cb);
            out_row[3] = 255;
            (&y_row[1..], &u_row[1..], &v_row[1..], &mut out_row[4..])
        } else {
            (y_row, u_row, v_row, out_row)
        };

        let (y_pairs, y_tail) = y_rem.as_chunks::<2>();
        let (out_pairs, out_tail) = out_rem.as_chunks_mut::<8>();
        for ((yp, op), (&u, &v)) in y_pairs
            .iter()
            .zip(out_pairs.iter_mut())
            .zip(u_rem.iter().zip(v_rem.iter()))
        {
            let cb = i32::from(u) - 128;
            let cr = i32::from(v) - 128;
            let r_off = c.r_cr * cr;
            let g_off = c.g_cb * cb + c.g_cr * cr;
            let b_off = c.b_cb * cb;

            let y0 = (i32::from(yp[0]) - c.y_offset) * c.y_scale;
            op[0] = clamp_u8(y0 + r_off);
            op[1] = clamp_u8(y0 + g_off);
            op[2] = clamp_u8(y0 + b_off);
            op[3] = 255;

            let y1 = (i32::from(yp[1]) - c.y_offset) * c.y_scale;
            op[4] = clamp_u8(y1 + r_off);
            op[5] = clamp_u8(y1 + g_off);
            op[6] = clamp_u8(y1 + b_off);
            op[7] = 255;
        }

        if let Some(&y_last) = y_tail.first() {
            let cb = i32::from(u_row[u_row.len() - 1]) - 128;
            let cr = i32::from(v_row[v_row.len() - 1]) - 128;
            let yv = (i32::from(y_last) - c.y_offset) * c.y_scale;
            out_tail[0] = clamp_u8(yv + c.r_cr * cr);
            out_tail[1] = clamp_u8(yv + c.g_cb * cb + c.g_cr * cr);
            out_tail[2] = clamp_u8(yv + c.b_cb * cb);
            out_tail[3] = 255;
        }
    }

    let _ = end_y;
    Ok(RgbaImage {
        width: area.width,
        height: area.height,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn float_yuv_to_rgb(y: u8, u: u8, v: u8, color: ColorSpec) -> [f64; 3] {
        let (yp, cb, cr) = match color.range {
            Range::Limited => (
                (f64::from(y) - 16.0) * 255.0 / 219.0,
                (f64::from(u) - 128.0) * 255.0 / 224.0,
                (f64::from(v) - 128.0) * 255.0 / 224.0,
            ),
            Range::Full => (f64::from(y), f64::from(u) - 128.0, f64::from(v) - 128.0),
        };
        let (r, g, b) = match color.matrix {
            Matrix::Bt709 => (
                yp + 1.5748 * cr,
                yp - 0.1873 * cb - 0.4681 * cr,
                yp + 1.8556 * cb,
            ),
            Matrix::Bt601 => (
                yp + 1.4020 * cr,
                yp - 0.3441 * cb - 0.7141 * cr,
                yp + 1.7720 * cb,
            ),
        };
        [
            r.clamp(0.0, 255.0),
            g.clamp(0.0, 255.0),
            b.clamp(0.0, 255.0),
        ]
    }

    fn rgb_to_yuv(r: f64, g: f64, b: f64, color: ColorSpec) -> (u8, u8, u8) {
        let (kr, kb) = match color.matrix {
            Matrix::Bt709 => (0.2126, 0.0722),
            Matrix::Bt601 => (0.299, 0.114),
        };
        let kg = 1.0 - kr - kb;
        let yp = kr * r + kg * g + kb * b;
        let cb = (b - yp) / (2.0 * (1.0 - kb));
        let cr = (r - yp) / (2.0 * (1.0 - kr));
        let (y, u, v) = match color.range {
            Range::Limited => (
                16.0 + yp * 219.0 / 255.0,
                128.0 + cb * 224.0 / 255.0,
                128.0 + cr * 224.0 / 255.0,
            ),
            Range::Full => (yp, 128.0 + cb, 128.0 + cr),
        };
        (
            y.round().clamp(0.0, 255.0) as u8,
            u.round().clamp(0.0, 255.0) as u8,
            v.round().clamp(0.0, 255.0) as u8,
        )
    }

    #[test]
    fn matches_float_formula_for_all_matrices_and_ranges() {
        let samples = [
            (0.0, 0.0, 0.0),       // black
            (255.0, 255.0, 255.0), // white
            (128.0, 128.0, 128.0), // gray 50%
            (255.0, 0.0, 0.0),     // red
            (0.0, 255.0, 0.0),     // green
            (0.0, 0.0, 255.0),     // blue
        ];
        for matrix in [Matrix::Bt709, Matrix::Bt601] {
            for range in [Range::Limited, Range::Full] {
                let color = ColorSpec { matrix, range };
                for (r, g, b) in samples {
                    let (y, u, v) = rgb_to_yuv(r, g, b, color);
                    let frame = Frame {
                        width: 2,
                        height: 2,
                        y: vec![y; 4],
                        u: vec![u],
                        v: vec![v],
                        color,
                    };
                    let rgba = i420_to_rgba(
                        &frame,
                        Rect {
                            x: 0,
                            y: 0,
                            width: 2,
                            height: 2,
                        },
                    )
                    .expect("convert");
                    let expected = float_yuv_to_rgb(y, u, v, color);
                    for px in rgba.data.as_chunks::<4>().0 {
                        assert_eq!(px[3], 255);
                        for ch in 0..3 {
                            let diff = (f64::from(px[ch]) - expected[ch]).abs();
                            assert!(
                                diff <= 1.0,
                                "{matrix:?} {range:?} rgb=({r},{g},{b}) yuv=({y},{u},{v}) ch={ch}: got {} expected {}",
                                px[ch],
                                expected[ch]
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rejects_invalid_or_out_of_bounds_area() {
        let frame = Frame {
            width: 4,
            height: 4,
            y: vec![16; 16],
            u: vec![128; 4],
            v: vec![128; 4],
            color: ColorSpec::default(),
        };
        for rect in [
            Rect {
                x: 0,
                y: 0,
                width: 0,
                height: 4,
            },
            Rect {
                x: 0,
                y: 0,
                width: 4,
                height: 0,
            },
            Rect {
                x: 3,
                y: 0,
                width: 2,
                height: 2,
            },
            Rect {
                x: 0,
                y: 3,
                width: 2,
                height: 2,
            },
        ] {
            let err = i420_to_rgba(&frame, rect).unwrap_err();
            assert_eq!(err.kind(), DecodeErrorKind::Unsupported);
        }
    }

    #[test]
    fn odd_origin_reads_correct_chroma_blocks() {
        let color = ColorSpec {
            matrix: Matrix::Bt601,
            range: Range::Full,
        };
        // 4x4 frame with 4 distinct 2x2 chroma blocks.
        let frame = Frame {
            width: 4,
            height: 4,
            y: vec![128; 16],
            u: vec![100, 140, 80, 180],
            v: vec![110, 150, 90, 190],
            color,
        };
        let full = i420_to_rgba(
            &frame,
            Rect {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
            },
        )
        .expect("full");
        let crop = i420_to_rgba(
            &frame,
            Rect {
                x: 1,
                y: 1,
                width: 3,
                height: 2,
            },
        )
        .expect("odd crop");

        for dy in 0..2 {
            for dx in 0..3 {
                let ci = (dy * 3 + dx) * 4;
                let fi = ((dy + 1) * 4 + (dx + 1)) * 4;
                assert_eq!(&crop.data[ci..ci + 4], &full.data[fi..fi + 4]);
            }
        }
    }

    #[test]
    fn rgba_md5_and_debug() {
        let img = RgbaImage {
            width: 1,
            height: 1,
            data: vec![b'a', b'b', b'c', b'd'],
        };
        assert_eq!(img.md5_hex(), "e2fc714c4727ee9395f324cd2e7f331f");
        let dbg = format!("{img:?}");
        assert!(dbg.contains("width: 1"));
        assert!(dbg.contains("height: 1"));
        assert!(!dbg.contains("97"));
    }
}
