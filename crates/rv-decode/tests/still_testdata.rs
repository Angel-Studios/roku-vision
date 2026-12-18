//! Tests for the live still of the Language screen in the test data.
#![forbid(unsafe_code)]

use std::fs;

use rv_decode::{UI_AREAS, decode_png_rgba};

#[test]
fn language_screen_still_has_the_active_area_and_its_metadata() {
    let path = rv_testkit::stills_dir().join("language-screen.png");
    let bytes = fs::read(&path).expect("read the Language screen still");
    let (image, text) = decode_png_rgba(&bytes).expect("decode the Language screen still");

    let (_, ui_width, ui_height) = UI_AREAS[0];
    assert_eq!((image.width, image.height), (ui_width, ui_height));
    assert_eq!(text.len(), 1, "the still has one text chunk");
    let (key, value) = &text[0];
    assert_eq!(key, "roku-vision");
    assert!(value.starts_with(r#"{"version":1,"#));
    assert!(value.contains(r#""rule":"ui_1280x720""#));
    assert!(value.contains(r#""frame":{"width":1920,"height":1080}"#));
}
