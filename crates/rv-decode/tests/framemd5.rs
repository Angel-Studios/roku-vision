//! Tests for the `parse_framemd5` integration test helper.
#![forbid(unsafe_code)]

mod common;

#[test]
fn parse_framemd5_skips_comments_and_extracts_hashes() {
    let sample = "\
#format: frame checksums
#version: 2
#stream#, dts, pts, duration, size, hash
0, 0, 0, 1, 3110400, fd6a3014da901afba87f6fccc9ad3220
   # indented comment
0, 1, 1, 1, 3110400, 6726faf960ac831b5ce60ec095e46bdd

0, 2, 2, 1, 3110400, a8d4b631d25e875851cfc8c8c6f04b38\r\n";

    assert_eq!(
        common::parse_framemd5(sample),
        vec![
            "fd6a3014da901afba87f6fccc9ad3220",
            "6726faf960ac831b5ce60ec095e46bdd",
            "a8d4b631d25e875851cfc8c8c6f04b38",
        ]
    );
}

#[test]
fn parse_framemd5_handles_empty_and_comments_only() {
    assert!(common::parse_framemd5("").is_empty());
    assert!(common::parse_framemd5("# header\n   \n# end\n").is_empty());
    assert!(common::parse_framemd5("0, 0, 0, 1, 0,   \n").is_empty());
}
