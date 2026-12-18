//! Host integration tests for `Pipeline` and `DecoderThread`.
#![forbid(unsafe_code)]

mod common;

use std::thread;
use std::time::{Duration, Instant};

use rv_decode::{
    DecoderConfig, DecoderThread, EncodedUnit, Pipeline, PushOutcome, is_keyframe, open_host,
};

#[test]
fn pipeline_skips_p_unit_before_first_keyframe_and_decodes_clip() {
    let (units, expected) = common::load_clip();
    let p_unit = units
        .iter()
        .find(|unit| !is_keyframe(unit))
        .expect("P unit in clip")
        .clone();

    let mut pipeline = Pipeline::new(open_host().expect("open host decoder"));
    let skipped = pipeline.push(EncodedUnit {
        data: p_unit,
        timestamp: 0,
        keyframe: false,
        after_loss: false,
        arrival: Instant::now(),
    });
    assert!(skipped.is_empty());
    assert_eq!(pipeline.stats().units_skipped, 1);

    let mut frames = Vec::with_capacity(expected.len());
    for (idx, data) in units.into_iter().enumerate() {
        let keyframe = is_keyframe(&data);
        frames.extend(pipeline.push(EncodedUnit {
            data,
            timestamp: (idx as u64) * 3000,
            keyframe,
            after_loss: false,
            arrival: Instant::now(),
        }));
    }
    frames.extend(pipeline.flush());

    assert_eq!(frames.len(), 450);
    for (idx, decoded) in frames.iter().enumerate() {
        assert_eq!(decoded.sequence, (idx as u64) + 1);
        assert_eq!(decoded.timestamp, (idx as u64) * 3000);
        assert_eq!(decoded.frame.md5_hex(), expected[idx], "frame {idx} MD5");
    }
}

#[test]
fn decoder_thread_decodes_clip_and_updates_latest_slot() {
    let (units, expected) = common::load_clip();
    let total = units.len();
    let thread = DecoderThread::spawn(DecoderConfig {
        queue: 512,
        backend: None,
    })
    .expect("spawn decoder thread");
    let sender = thread.sender();

    for (idx, data) in units.into_iter().enumerate() {
        let keyframe = is_keyframe(&data);
        let outcome = sender.push(EncodedUnit {
            data,
            timestamp: (idx as u64) * 3000,
            keyframe,
            after_loss: false,
            arrival: Instant::now(),
        });
        assert_eq!(outcome, PushOutcome::Queued, "unit {idx}");
    }

    let deadline = Instant::now() + Duration::from_secs(60);
    while thread.stats().units_in < total as u64 {
        assert!(Instant::now() < deadline, "timed out after push");
        thread::sleep(Duration::from_millis(10));
    }

    let latest = thread.latest().expect("latest frame in slot");
    assert_eq!(latest.sequence, 450);
    assert_eq!(latest.timestamp, ((total - 1) as u64) * 3000);
    assert_eq!(latest.frame.md5_hex(), expected[total - 1]);

    let stats = thread.close();
    assert_eq!(stats.frames_out, 450);
    assert_eq!(stats.units_dropped, 0);
    assert_eq!(stats.errors, 0);
}
