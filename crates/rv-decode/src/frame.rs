//! Decoded I420 frame types, color properties, and NV12 conversion.

use std::fmt::{self, Write as _};

use md5::{Digest, Md5};

use crate::error::{DecodeError, DecodeErrorKind};

/// The YCbCr color matrix of a [`Frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Matrix {
    /// ITU-R BT.601 color matrix.
    Bt601,
    /// ITU-R BT.709 color matrix.
    #[default]
    Bt709,
}

/// The sample range of a [`Frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Range {
    /// Limited (TV) range: luma 16 to 235, chroma 16 to 240.
    #[default]
    Limited,
    /// Full range: luma and chroma 0 to 255.
    Full,
}

/// The color matrix and sample range of a [`Frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ColorSpec {
    /// The YCbCr color matrix.
    pub matrix: Matrix,
    /// The sample value range.
    pub range: Range,
}

/// One decoded picture as packed I420 (YUV 4:2:0, 8 bit), with no extra pad bytes in a row.
#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    /// Picture width in pixels.
    pub width: u32,
    /// Picture height in pixels.
    pub height: u32,
    /// Luma plane (Y), packed row by row (`width * height` bytes).
    pub y: Vec<u8>,
    /// Chroma plane (U / Cb), packed row by row.
    pub u: Vec<u8>,
    /// Chroma plane (V / Cr), packed row by row.
    pub v: Vec<u8>,
    /// Color matrix and sample range of the frame.
    pub color: ColorSpec,
}

impl Frame {
    /// Compute the MD5 of `y`, then `u`, then `v`, as lowercase hex.
    ///
    /// The result agrees with `ffmpeg -f framemd5 -pix_fmt yuv420p`.
    #[must_use]
    pub fn md5_hex(&self) -> String {
        let mut hasher = Md5::new();
        hasher.update(&self.y);
        hasher.update(&self.u);
        hasher.update(&self.v);
        let digest = hasher.finalize();

        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    }

    /// Return the chroma plane width and height: `(ceil(width / 2), ceil(height / 2))`.
    #[must_use]
    pub fn chroma_size(&self) -> (u32, u32) {
        (self.width.div_ceil(2), self.height.div_ceil(2))
    }
}

impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Frame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("color", &self.color)
            .finish()
    }
}

/// Copy an NV12 picture (Y plane and paired Cb Cr plane) into a packed I420 [`Frame`].
///
/// Read `width` by `height` luma samples from `y` with `y_stride` bytes in each row.
/// Read `ceil(width / 2)` by `ceil(height / 2)` paired Cb Cr bytes from `uv` with
/// `uv_stride` bytes in each row.
///
/// # Errors
///
/// Return [`DecodeErrorKind::Unsupported`] if `width` or `height` is above `u32::MAX`,
/// if a byte count overflows, if a stride is too small, or if an input slice is too short.
pub fn nv12_to_i420(
    y: &[u8],
    y_stride: usize,
    uv: &[u8],
    uv_stride: usize,
    width: usize,
    height: usize,
    color: ColorSpec,
) -> Result<Frame, DecodeError> {
    let width_u32 = u32::try_from(width)
        .map_err(|_| DecodeError::new(DecodeErrorKind::Unsupported, "Frame width is too large."))?;
    let height_u32 = u32::try_from(height).map_err(|_| {
        DecodeError::new(DecodeErrorKind::Unsupported, "Frame height is too large.")
    })?;

    let chroma_w = width.div_ceil(2);
    let chroma_h = height.div_ceil(2);
    let uv_row_bytes = chroma_w.checked_mul(2).ok_or_else(|| {
        DecodeError::new(DecodeErrorKind::Unsupported, "Chroma row size overflow.")
    })?;

    if y_stride < width {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            format!("y_stride ({y_stride}) is smaller than width ({width})."),
        ));
    }
    if uv_stride < uv_row_bytes {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            format!("uv_stride ({uv_stride}) is smaller than chroma row bytes ({uv_row_bytes})."),
        ));
    }

    if height > 0 {
        let needed_y = (height - 1)
            .checked_mul(y_stride)
            .and_then(|offset| offset.checked_add(width))
            .ok_or_else(|| {
                DecodeError::new(DecodeErrorKind::Unsupported, "Y plane byte size overflow.")
            })?;
        if y.len() < needed_y {
            return Err(DecodeError::new(
                DecodeErrorKind::Unsupported,
                format!("Y slice length ({}) is smaller than {needed_y}.", y.len()),
            ));
        }
    }

    if chroma_h > 0 {
        let needed_uv = (chroma_h - 1)
            .checked_mul(uv_stride)
            .and_then(|offset| offset.checked_add(uv_row_bytes))
            .ok_or_else(|| {
                DecodeError::new(DecodeErrorKind::Unsupported, "UV plane byte size overflow.")
            })?;
        if uv.len() < needed_uv {
            return Err(DecodeError::new(
                DecodeErrorKind::Unsupported,
                format!(
                    "UV slice length ({}) is smaller than {needed_uv}.",
                    uv.len()
                ),
            ));
        }
    }

    let y_total = width.checked_mul(height).ok_or_else(|| {
        DecodeError::new(
            DecodeErrorKind::Unsupported,
            "Packed Y plane size overflow.",
        )
    })?;
    let chroma_total = chroma_w.checked_mul(chroma_h).ok_or_else(|| {
        DecodeError::new(
            DecodeErrorKind::Unsupported,
            "Packed chroma plane size overflow.",
        )
    })?;

    let mut out_y = Vec::with_capacity(y_total);
    for row in 0..height {
        let start = row * y_stride;
        out_y.extend_from_slice(&y[start..start + width]);
    }

    let mut out_u = Vec::with_capacity(chroma_total);
    let mut out_v = Vec::with_capacity(chroma_total);
    for row in 0..chroma_h {
        let start = row * uv_stride;
        for &[u, v] in uv[start..start + uv_row_bytes].as_chunks::<2>().0 {
            out_u.push(u);
            out_v.push(v);
        }
    }

    Ok(Frame {
        width: width_u32,
        height: height_u32,
        y: out_y,
        u: out_u,
        v: out_v,
        color,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_md5_hex_matches_known_values() {
        let empty = Frame {
            width: 0,
            height: 0,
            y: Vec::new(),
            u: Vec::new(),
            v: Vec::new(),
            color: ColorSpec::default(),
        };
        assert_eq!(empty.md5_hex(), "d41d8cd98f00b204e9800998ecf8427e");

        let frame = Frame {
            width: 2,
            height: 2,
            y: vec![b'a', b'b', b'c', b'd'],
            u: vec![b'e'],
            v: vec![b'f'],
            color: ColorSpec::default(),
        };
        assert_eq!(frame.md5_hex(), "e80b5017098950fc58aad83c8c14978e");
    }

    #[test]
    fn frame_debug_writes_size_and_color_only() {
        let frame = Frame {
            width: 2,
            height: 2,
            y: vec![11, 22, 33, 44],
            u: vec![55],
            v: vec![66],
            color: ColorSpec {
                matrix: Matrix::Bt601,
                range: Range::Full,
            },
        };
        let text = format!("{frame:?}");
        assert!(text.contains("width: 2"));
        assert!(text.contains("height: 2"));
        assert!(text.contains("Bt601"));
        assert!(text.contains("Full"));
        assert!(!text.contains("11"));
        assert!(!text.contains("55"));
        assert!(!text.contains("66"));
    }

    #[test]
    fn nv12_to_i420_copies_strided_planes() {
        let y = [
            1, 2, 3, 4, 0xee, 0xee, // row 0
            5, 6, 7, 8, 0xee, 0xee, // row 1
            9, 10, 11, 12, 0xee, 0xee, // row 2
            13, 14, 15, 16, 0xee, 0xee, // row 3
        ];
        let uv = [
            100, 200, 101, 201, 0xff, 0xff, // chroma row 0
            102, 202, 103, 203, 0xff, 0xff, // chroma row 1
        ];
        let color = ColorSpec::default();

        let frame = nv12_to_i420(&y, 6, &uv, 6, 4, 4, color).expect("valid NV12");
        assert_eq!(frame.width, 4);
        assert_eq!(frame.height, 4);
        assert_eq!(frame.chroma_size(), (2, 2));
        assert_eq!(frame.color, color);
        assert_eq!(frame.y, (1..=16).collect::<Vec<u8>>());
        assert_eq!(frame.u, vec![100, 101, 102, 103]);
        assert_eq!(frame.v, vec![200, 201, 202, 203]);
    }

    #[test]
    fn nv12_to_i420_accepts_odd_size_tight_last_row_and_empty() {
        let empty = nv12_to_i420(&[], 0, &[], 0, 0, 0, ColorSpec::default()).expect("empty");
        assert_eq!(empty.chroma_size(), (0, 0));
        assert!(empty.y.is_empty());

        let y = [
            10, 11, 12, 0xaa, // row 0
            20, 21, 22, 0xaa, // row 1
            30, 31, 32, // row 2 (tight)
        ];
        let uv = [
            1, 2, 3, 4, 0xbb, // chroma row 0
            5, 6, 7, 8, // chroma row 1 (tight)
        ];

        let frame = nv12_to_i420(&y, 4, &uv, 5, 3, 3, ColorSpec::default()).expect("odd tight");
        assert_eq!(frame.width, 3);
        assert_eq!(frame.height, 3);
        assert_eq!(frame.chroma_size(), (2, 2));
        assert_eq!(frame.y, vec![10, 11, 12, 20, 21, 22, 30, 31, 32]);
        assert_eq!(frame.u, vec![1, 3, 5, 7]);
        assert_eq!(frame.v, vec![2, 4, 6, 8]);
    }

    #[test]
    fn nv12_to_i420_rejects_small_stride_and_short_plane() {
        let color = ColorSpec::default();
        let y = [0u8; 16];
        let uv = [0u8; 8];

        let err = nv12_to_i420(&y, 3, &uv, 4, 4, 4, color).unwrap_err();
        assert_eq!(err.kind(), DecodeErrorKind::Unsupported);

        let err = nv12_to_i420(&y, 4, &uv, 3, 4, 4, color).unwrap_err();
        assert_eq!(err.kind(), DecodeErrorKind::Unsupported);

        let err = nv12_to_i420(&y[..15], 4, &uv, 4, 4, 4, color).unwrap_err();
        assert_eq!(err.kind(), DecodeErrorKind::Unsupported);

        let err = nv12_to_i420(&y, 4, &uv[..7], 4, 4, 4, color).unwrap_err();
        assert_eq!(err.kind(), DecodeErrorKind::Unsupported);

        let err = nv12_to_i420(&[], usize::MAX, &[], 0, 1, 2, color).unwrap_err();
        assert_eq!(err.kind(), DecodeErrorKind::Unsupported);
    }
}
