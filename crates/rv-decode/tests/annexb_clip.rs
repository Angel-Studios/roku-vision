//! Integration tests against the recorded Annex-B clip and reference frame MD5 file.
#![forbid(unsafe_code)]

mod common;

use std::fs;

use rv_decode::{AccessUnitSplitter, is_keyframe, parameter_sets};

#[test]
fn splitter_reads_recorded_clip_units_and_keyframes() {
    let bytes = fs::read(rv_testkit::media_annexb_path()).expect("read clip.h264");
    let units: Vec<&[u8]> = AccessUnitSplitter::new(&bytes).collect();
    assert_eq!(units.len(), 450);

    let mut keyframes = 0usize;
    for unit in units {
        if is_keyframe(unit) {
            keyframes += 1;
            assert!(parameter_sets(unit).is_some());
        }
    }
    assert_eq!(keyframes, 15);
}

#[test]
fn recorded_framemd5_has_450_hashes() {
    let text = fs::read_to_string(rv_testkit::media_framemd5_path()).expect("read clip.framemd5");
    let hashes = common::parse_framemd5(&text);
    assert_eq!(hashes.len(), 450);
}
