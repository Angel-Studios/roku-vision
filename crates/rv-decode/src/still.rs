//! PNG and JPEG still encode and PNG decode for [`RgbaImage`].

use std::io::Cursor;

use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;

use crate::color::RgbaImage;
use crate::error::{DecodeError, DecodeErrorKind};

const MAX_DIMENSION: u32 = 65535;
const MAX_TEXT_KEY_BYTES: usize = 79;

fn is_valid_latin1(text: &str) -> bool {
    text.chars().all(|ch| {
        let code = ch as u32;
        code > 0 && code <= 0xff
    })
}

fn rgba_to_rgb(image: &RgbaImage) -> Result<Vec<u8>, DecodeError> {
    if image.width == 0 || image.height == 0 {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            "Image must have positive width and height.",
        ));
    }
    if image.width > MAX_DIMENSION || image.height > MAX_DIMENSION {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            format!("Image dimensions must not exceed {MAX_DIMENSION}."),
        ));
    }

    let pixels = (image.width as usize)
        .checked_mul(image.height as usize)
        .ok_or_else(|| DecodeError::new(DecodeErrorKind::Unsupported, "Image size overflow."))?;
    let expected_rgba = pixels
        .checked_mul(4)
        .ok_or_else(|| DecodeError::new(DecodeErrorKind::Unsupported, "Image size overflow."))?;
    if image.data.len() < expected_rgba {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            "Image buffer is too short.",
        ));
    }

    let rgb_len = pixels
        .checked_mul(3)
        .ok_or_else(|| DecodeError::new(DecodeErrorKind::Unsupported, "RGB buffer overflow."))?;
    let mut rgb = Vec::with_capacity(rgb_len);
    for px in image.data[..expected_rgba].as_chunks::<4>().0 {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    Ok(rgb)
}

/// Encode `image` as an 8-bit RGB PNG with default compression, adaptive filter, and `tEXt` chunks.
///
/// The output omits alpha (always 255) and is deterministic for the same inputs.
///
/// # Errors
///
/// Return [`DecodeErrorKind::Unsupported`] if the image is empty, above `65535` pixels on a side,
/// or short. Return [`DecodeErrorKind::Encode`] if a text key is empty or above 79 bytes, if a
/// key or value is not Latin-1 (or holds a NUL byte), or if the PNG encoder fails.
pub fn encode_png(image: &RgbaImage, text: &[(&str, &str)]) -> Result<Vec<u8>, DecodeError> {
    for &(key, value) in text {
        if key.is_empty() || key.len() > MAX_TEXT_KEY_BYTES {
            return Err(DecodeError::new(
                DecodeErrorKind::Encode,
                "PNG text key must be 1 to 79 bytes.",
            ));
        }
        if !is_valid_latin1(key) || !is_valid_latin1(value) {
            return Err(DecodeError::new(
                DecodeErrorKind::Encode,
                "PNG text key and value must be Latin-1 with no NUL byte.",
            ));
        }
    }

    let rgb = rgba_to_rgb(image)?;
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::default());
    encoder.set_filter(png::Filter::Adaptive);

    for &(key, value) in text {
        encoder
            .add_text_chunk(key.to_owned(), value.to_owned())
            .map_err(|err| {
                DecodeError::new(
                    DecodeErrorKind::Encode,
                    format!("PNG text chunk failed: {err}."),
                )
            })?;
    }

    let mut writer = encoder.write_header().map_err(|err| {
        DecodeError::new(
            DecodeErrorKind::Encode,
            format!("PNG header encode failed: {err}."),
        )
    })?;
    writer.write_image_data(&rgb).map_err(|err| {
        DecodeError::new(
            DecodeErrorKind::Encode,
            format!("PNG pixel encode failed: {err}."),
        )
    })?;
    writer.finish().map_err(|err| {
        DecodeError::new(
            DecodeErrorKind::Encode,
            format!("PNG finish failed: {err}."),
        )
    })?;
    Ok(out)
}

/// Encode `image` as a baseline JPEG with `quality` in `1..=100`.
///
/// The JPEG holds no metadata.
///
/// # Errors
///
/// Return [`DecodeErrorKind::Unsupported`] if `quality` is outside `1..=100`, or if the image is
/// empty, above `65535` pixels on a side, or short. Return [`DecodeErrorKind::Encode`] if the
/// JPEG encoder fails.
pub fn encode_jpeg(image: &RgbaImage, quality: u8) -> Result<Vec<u8>, DecodeError> {
    if !(1..=100).contains(&quality) {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            format!("JPEG quality {quality} must be in 1 to 100."),
        ));
    }

    let rgb = rgba_to_rgb(image)?;
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder
        .encode(&rgb, image.width, image.height, ExtendedColorType::Rgb8)
        .map_err(|err| {
            DecodeError::new(
                DecodeErrorKind::Encode,
                format!("JPEG encode failed: {err}."),
            )
        })?;
    Ok(out)
}

/// Decode an 8-bit RGB or RGBA PNG and return its [`RgbaImage`] and `tEXt` chunks.
///
/// RGB inputs get alpha `255`.
///
/// # Errors
///
/// Return [`DecodeErrorKind::InvalidData`] if the PNG bytes are invalid. Return
/// [`DecodeErrorKind::Unsupported`] if the color type is not 8-bit RGB or RGBA.
pub fn decode_png_rgba(bytes: &[u8]) -> Result<(RgbaImage, Vec<(String, String)>), DecodeError> {
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let mut reader = decoder.read_info().map_err(|err| {
        DecodeError::new(
            DecodeErrorKind::InvalidData,
            format!("PNG header decode failed: {err}."),
        )
    })?;

    let header = reader.info();
    if header.bit_depth != png::BitDepth::Eight
        || !matches!(
            header.color_type,
            png::ColorType::Rgb | png::ColorType::Rgba
        )
    {
        return Err(DecodeError::new(
            DecodeErrorKind::Unsupported,
            "PNG decoder accepts only 8-bit RGB or RGBA.",
        ));
    }

    let buf_size = reader.output_buffer_size().ok_or_else(|| {
        DecodeError::new(DecodeErrorKind::Unsupported, "PNG output size overflow.")
    })?;
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).map_err(|err| {
        DecodeError::new(
            DecodeErrorKind::InvalidData,
            format!("PNG frame decode failed: {err}."),
        )
    })?;
    let raw = &buf[..info.buffer_size()];

    let data = match (info.bit_depth, info.color_type) {
        (png::BitDepth::Eight, png::ColorType::Rgba) => raw.to_vec(),
        (png::BitDepth::Eight, png::ColorType::Rgb) => {
            let pixels = raw.len() / 3;
            let mut rgba = Vec::with_capacity(pixels * 4);
            for px in raw.as_chunks::<3>().0 {
                rgba.push(px[0]);
                rgba.push(px[1]);
                rgba.push(px[2]);
                rgba.push(255);
            }
            rgba
        }
        _ => {
            return Err(DecodeError::new(
                DecodeErrorKind::Unsupported,
                "PNG decoder accepts only 8-bit RGB or RGBA.",
            ));
        }
    };

    reader.finish().map_err(|err| {
        DecodeError::new(
            DecodeErrorKind::InvalidData,
            format!("PNG end decode failed: {err}."),
        )
    })?;

    let text = reader
        .info()
        .uncompressed_latin1_text
        .iter()
        .map(|chunk| (chunk.keyword.clone(), chunk.text.clone()))
        .collect();

    Ok((
        RgbaImage {
            width: info.width,
            height: info.height,
            data,
        },
        text,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_image() -> RgbaImage {
        let mut data = Vec::with_capacity(16 * 12 * 4);
        for y in 0..12u8 {
            for x in 0..16u8 {
                data.extend_from_slice(&[x * 16, y * 20, x.wrapping_add(y) * 9, 255]);
            }
        }
        RgbaImage {
            width: 16,
            height: 12,
            data,
        }
    }

    fn find_sof0_size(jpeg: &[u8]) -> Option<(u16, u16)> {
        if jpeg.len() < 4 || jpeg[0] != 0xff || jpeg[1] != 0xd8 {
            return None;
        }
        let mut i = 2usize;
        while i + 3 < jpeg.len() {
            if jpeg[i] != 0xff {
                return None;
            }
            while i < jpeg.len() && jpeg[i] == 0xff {
                i += 1;
            }
            if i >= jpeg.len() {
                return None;
            }
            let marker = jpeg[i];
            i += 1;
            if marker == 0xd9 || marker == 0xda {
                return None;
            }
            if i + 2 > jpeg.len() {
                return None;
            }
            let len = u16::from_be_bytes([jpeg[i], jpeg[i + 1]]) as usize;
            if len < 2 || i + len > jpeg.len() {
                return None;
            }
            if marker == 0xc0 && len >= 7 {
                let height = u16::from_be_bytes([jpeg[i + 3], jpeg[i + 4]]);
                let width = u16::from_be_bytes([jpeg[i + 5], jpeg[i + 6]]);
                return Some((height, width));
            }
            i += len;
        }
        None
    }

    #[test]
    fn png_roundtrip_keeps_pixels_and_text_and_is_deterministic() {
        let img = sample_image();
        let text = [
            ("roku-vision", "{\"version\":1}"),
            ("comment", "caf\u{00e9}"),
        ];
        let a = encode_png(&img, &text).expect("encode png 1");
        let b = encode_png(&img, &text).expect("encode png 2");
        assert_eq!(a, b);

        let (decoded, decoded_text) = decode_png_rgba(&a).expect("decode png");
        assert_eq!(decoded, img);
        assert_eq!(
            decoded_text,
            vec![
                ("roku-vision".to_owned(), "{\"version\":1}".to_owned()),
                ("comment".to_owned(), "caf\u{00e9}".to_owned()),
            ]
        );
    }

    #[test]
    fn png_rejects_bad_text_key_or_non_latin1() {
        let img = sample_image();
        let long_key = "k".repeat(80);
        for (key, value) in [
            ("", "ok"),
            (long_key.as_str(), "ok"),
            ("bad\0key", "ok"),
            ("ok", "non-latin1-\u{2603}"),
        ] {
            let err = encode_png(&img, &[(key, value)]).unwrap_err();
            assert_eq!(err.kind(), DecodeErrorKind::Encode);
        }
    }

    #[test]
    fn jpeg_markers_size_and_quality_bounds() {
        let img = sample_image();
        assert_eq!(
            encode_jpeg(&img, 0).unwrap_err().kind(),
            DecodeErrorKind::Unsupported
        );
        assert_eq!(
            encode_jpeg(&img, 101).unwrap_err().kind(),
            DecodeErrorKind::Unsupported
        );

        let jpeg = encode_jpeg(&img, 90).expect("encode jpeg");
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
        assert!(jpeg.ends_with(&[0xff, 0xd9]));
        assert_eq!(find_sof0_size(&jpeg), Some((12, 16)));
    }

    #[test]
    fn rejects_dimension_above_65535() {
        let huge = RgbaImage {
            width: 65536,
            height: 1,
            data: Vec::new(),
        };
        assert_eq!(
            encode_png(&huge, &[]).unwrap_err().kind(),
            DecodeErrorKind::Unsupported
        );
        assert_eq!(
            encode_jpeg(&huge, 90).unwrap_err().kind(),
            DecodeErrorKind::Unsupported
        );
    }
}
