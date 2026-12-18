//! Host decoder tests against the recorded clip and damaged inputs.
#![forbid(unsafe_code)]

mod common;

use rv_decode::{host_backend, is_keyframe, nal_units, open_host};

struct Xorshift64(u64);

impl Xorshift64 {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 { 1 } else { seed })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_u8(&mut self) -> u8 {
        self.next_u64() as u8
    }
}

fn keyframe_indexes(units: &[Vec<u8>]) -> Vec<usize> {
    units
        .iter()
        .enumerate()
        .filter_map(|(idx, unit)| is_keyframe(unit).then_some(idx))
        .collect()
}

fn decode_with_recovery(units: &[Vec<u8>]) -> (Vec<String>, usize) {
    let mut decoder = open_host().expect("open host decoder");
    let mut hashes = Vec::new();
    let mut errors = 0usize;
    let mut wait_keyframe = false;

    for unit in units {
        if wait_keyframe {
            if !is_keyframe(unit) {
                continue;
            }
            wait_keyframe = false;
        }
        match decoder.decode(unit) {
            Ok(frames) => {
                for frame in frames {
                    hashes.push(frame.md5_hex());
                }
            }
            Err(_) => {
                errors += 1;
                decoder.reset().expect("reset after error");
                wait_keyframe = true;
            }
        }
    }

    for frame in decoder.flush().expect("flush decoder") {
        hashes.push(frame.md5_hex());
    }
    (hashes, errors)
}

fn assert_tail_matches(actual: &[String], expected: &[String], count: usize) {
    assert!(
        actual.len() >= count,
        "expected at least {count} output frames, got {}",
        actual.len()
    );
    assert_eq!(
        &actual[actual.len() - count..],
        &expected[expected.len() - count..]
    );
}

#[test]
fn clean_decode_matches_reference_md5s() {
    let (units, expected) = common::load_clip();
    let mut decoder = open_host().expect("open host decoder");
    let info = decoder.info();
    assert_eq!(Some(info.backend), host_backend());
    #[cfg(target_os = "linux")]
    assert!(info.version.is_some());

    let mut frames = Vec::with_capacity(expected.len());
    for unit in &units {
        frames.extend(decoder.decode(unit).expect("decode unit"));
    }
    frames.extend(decoder.flush().expect("flush decoder"));

    assert_eq!(frames.len(), 450);
    for (idx, frame) in frames.iter().enumerate() {
        assert_eq!((frame.width, frame.height), (1920, 1080), "frame {idx}");
        assert_eq!(frame.md5_hex(), expected[idx], "frame {idx} MD5");
    }
}

#[test]
fn reset_and_resume_at_third_keyframe() {
    let (units, expected) = common::load_clip();
    let kfs = keyframe_indexes(&units);
    assert!(kfs.len() >= 3);
    let second_kf = kfs[1];
    let third_kf = kfs[2];

    let mut decoder = open_host().expect("open host decoder");
    for unit in &units[..second_kf] {
        let _ = decoder.decode(unit).expect("decode prefix unit");
    }
    decoder.reset().expect("reset decoder");

    let mut tail_hashes = Vec::new();
    for unit in &units[third_kf..] {
        for frame in decoder.decode(unit).expect("decode tail unit") {
            tail_hashes.push(frame.md5_hex());
        }
    }
    for frame in decoder.flush().expect("flush decoder") {
        tail_hashes.push(frame.md5_hex());
    }

    assert_eq!(tail_hashes, expected[third_kf..]);
}

#[test]
fn damaged_truncated_second_keyframe_recovers() {
    let (mut units, expected) = common::load_clip();
    let kfs = keyframe_indexes(&units);
    let second_kf = kfs[1];
    let third_kf = kfs[2];

    let half = units[second_kf].len() / 2;
    units[second_kf].truncate(half);

    let (actual, _errors) = decode_with_recovery(&units);
    assert_tail_matches(&actual, &expected, expected.len() - third_kf);
}

#[test]
fn damaged_corrupted_slices_recover() {
    let (mut units, expected) = common::load_clip();
    let kfs = keyframe_indexes(&units);
    let second_kf = kfs[1];
    let last_damaged = second_kf + 5;
    let recovery_kf = kfs
        .iter()
        .copied()
        .find(|&idx| idx > last_damaged)
        .expect("keyframe after damaged units");

    let mut rng = Xorshift64::new(0x5eed_c604_1234_5678);
    for unit in &mut units[second_kf + 1..=last_damaged] {
        let mut rebuilt = Vec::with_capacity(unit.len());
        for nal in nal_units(unit) {
            rebuilt.extend_from_slice(&[0, 0, 0, 1]);
            let mut copy = nal.to_vec();
            for byte in copy.iter_mut().skip(5) {
                if rng.next_u64().is_multiple_of(10) {
                    *byte = rng.next_u8();
                }
            }
            rebuilt.extend_from_slice(&copy);
        }
        *unit = rebuilt;
    }

    let (actual, _errors) = decode_with_recovery(&units);
    assert_tail_matches(&actual, &expected, expected.len() - recovery_kf);
}

#[test]
fn damaged_empty_and_no_start_code_units_recover() {
    let (units, expected) = common::load_clip();
    let kfs = keyframe_indexes(&units);
    let first_kf = kfs[0];
    let second_kf = kfs[1];

    let mut stream = Vec::with_capacity(units.len() + 4);
    stream.push(Vec::new());
    stream.push(vec![0xaa, 0xbb, 0xcc, 0xdd]);
    stream.extend_from_slice(&units[..=first_kf]);
    stream.push(Vec::new());
    stream.push(vec![0x11, 0x22, 0x33, 0x44, 0x55]);
    stream.extend_from_slice(&units[first_kf + 1..]);

    let (actual, _errors) = decode_with_recovery(&stream);
    assert_tail_matches(&actual, &expected, expected.len() - second_kf);
}

#[test]
fn damaged_random_64k_unit_recovers() {
    let (units, expected) = common::load_clip();
    let kfs = keyframe_indexes(&units);
    let second_kf = kfs[1];
    let third_kf = kfs[2];

    let mut rng = Xorshift64::new(0xdead_beef_c604_0001);
    let mut noise = vec![0u8; 64 * 1024];
    for byte in &mut noise {
        *byte = rng.next_u8();
    }

    let mut stream = Vec::with_capacity(units.len() + 1);
    stream.extend_from_slice(&units[..=second_kf]);
    stream.push(noise);
    stream.extend_from_slice(&units[second_kf + 1..]);

    let (actual, _errors) = decode_with_recovery(&stream);
    assert_tail_matches(&actual, &expected, expected.len() - third_kf);
}
