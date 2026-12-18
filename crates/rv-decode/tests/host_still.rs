//! Host integration test for PNG and JPEG still encode on the recorded clip.
#![forbid(unsafe_code)]

mod common;

use std::time::Instant;

use rv_decode::{
    decode_png_rgba, detect_active_area, encode_jpeg, encode_png, i420_to_rgba, open_host,
};

#[test]
fn first_frame_png_and_jpeg_encode() {
    let (units, _hashes) = common::load_clip();
    let mut decoder = open_host().expect("open host decoder");

    let mut first = None;
    for unit in &units {
        if let Some(frame) = decoder
            .decode(unit)
            .expect("decode unit")
            .into_iter()
            .next()
        {
            first = Some(frame);
            break;
        }
    }
    let frame = first.expect("first decoded frame");
    let area = detect_active_area(&frame);
    let rgba = i420_to_rgba(&frame, area.rect).expect("convert active area");

    let meta = [("roku-vision", "{\"version\":1}")];
    let png_start = Instant::now();
    let png_bytes = encode_png(&rgba, &meta).expect("encode png");
    let png_ms = png_start.elapsed().as_secs_f64() * 1000.0;

    let (decoded, text) = decode_png_rgba(&png_bytes).expect("decode png");
    assert_eq!((decoded.width, decoded.height), (1280, 720));
    assert_eq!(decoded.data, rgba.data);
    assert_eq!(
        text,
        vec![("roku-vision".to_owned(), "{\"version\":1}".to_owned())]
    );

    let jpeg_start = Instant::now();
    let jpeg_bytes = encode_jpeg(&rgba, 90).expect("encode jpeg");
    let jpeg_ms = jpeg_start.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "png: {} bytes ({png_ms:.2} ms), jpeg: {} bytes ({jpeg_ms:.2} ms)",
        png_bytes.len(),
        jpeg_bytes.len()
    );
    assert!(
        jpeg_bytes.len() > 10_000,
        "jpeg size too small: {}",
        jpeg_bytes.len()
    );
    assert!(
        jpeg_bytes.len() < png_bytes.len() * 2,
        "jpeg size {} not below 2x png size {}",
        jpeg_bytes.len(),
        png_bytes.len()
    );
}
