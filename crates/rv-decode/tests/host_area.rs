//! Host integration test for active area detection and RGBA conversion on the recorded clip.
#![forbid(unsafe_code)]

mod common;

use rv_decode::{AreaRule, Rect, detect_active_area, i420_to_rgba, open_host};

#[test]
fn recorded_clip_active_area_and_black_margin() {
    let (units, _hashes) = common::load_clip();
    let mut decoder = open_host().expect("open host decoder");

    let mut frame_index = 0usize;
    let mut first_frame = None;
    let expected_rect = Rect {
        x: 0,
        y: 0,
        width: 1280,
        height: 720,
    };

    for unit in &units {
        for frame in decoder.decode(unit).expect("decode unit") {
            if frame_index == 0 {
                first_frame = Some(frame.clone());
            }
            if frame_index.is_multiple_of(30) {
                let area = detect_active_area(&frame);
                assert_eq!(area.rule, AreaRule::Ui1280x720, "frame {frame_index}");
                assert_eq!(area.rect, expected_rect, "frame {frame_index}");
            }
            frame_index += 1;
        }
    }
    for frame in decoder.flush().expect("flush decoder") {
        if frame_index.is_multiple_of(30) {
            let area = detect_active_area(&frame);
            assert_eq!(area.rule, AreaRule::Ui1280x720, "frame {frame_index}");
            assert_eq!(area.rect, expected_rect, "frame {frame_index}");
        }
        frame_index += 1;
    }
    assert_eq!(frame_index, 450);

    let first = first_frame.expect("first decoded frame");
    let crop = i420_to_rgba(&first, expected_rect).expect("convert active area");
    assert_eq!((crop.width, crop.height), (1280, 720));
    assert_eq!(crop.data.len(), 1280 * 720 * 4);

    let full = i420_to_rgba(
        &first,
        Rect {
            x: 0,
            y: 0,
            width: first.width,
            height: first.height,
        },
    )
    .expect("convert full frame");

    let mut sum = 0u64;
    let mut count = 0u64;
    let width = full.width as usize;
    for row in full.data.chunks_exact(width * 4) {
        for px in row[1280 * 4..].as_chunks::<4>().0 {
            sum += u64::from(px[0]) + u64::from(px[1]) + u64::from(px[2]);
            count += 3;
        }
    }
    let mean = sum as f64 / count as f64;
    assert!(mean <= 2.0, "expected black right margin, got mean {mean}");
}
