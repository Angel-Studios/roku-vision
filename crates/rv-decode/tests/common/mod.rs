//! Shared helpers for `rv-decode` integration tests.
#![allow(dead_code)]

use std::fs;

use rv_decode::AccessUnitSplitter;

/// Read a framemd5 file: the last comma-separated field of each line that does not start with `#`.
#[must_use]
pub(crate) fn parse_framemd5(text: &str) -> Vec<String> {
    let mut hashes = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(last) = trimmed.rsplit(',').next() {
            let hash = last.trim();
            if !hash.is_empty() {
                hashes.push(hash.to_owned());
            }
        }
    }
    hashes
}

/// Read the 450 Annex-B access units and 450 reference MD5 hashes of the recorded clip.
#[must_use]
pub(crate) fn load_clip() -> (Vec<Vec<u8>>, Vec<String>) {
    let bytes = fs::read(rv_testkit::media_annexb_path()).expect("read clip.h264");
    let units: Vec<Vec<u8>> = AccessUnitSplitter::new(&bytes)
        .map(<[u8]>::to_vec)
        .collect();
    let text = fs::read_to_string(rv_testkit::media_framemd5_path()).expect("read clip.framemd5");
    let hashes = parse_framemd5(&text);
    assert_eq!(units.len(), 450);
    assert_eq!(hashes.len(), 450);
    (units, hashes)
}
