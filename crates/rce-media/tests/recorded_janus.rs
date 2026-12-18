//! Parse checks against the redacted Janus signaling records of live check 2.
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;

use rce_media::parse_incoming;
use serde_json::Value;

#[test]
fn recorded_janus_messages_parse() {
    let dir = rv_testkit::janus_recorded_dir();
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("read janus recorded dir")
        .map(|entry| entry.expect("dir entry").path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .collect();
    paths.sort();
    assert_eq!(paths.len(), 22);

    for path in paths {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = fs::read_to_string(&path).expect("read record file");
        let envelope: Value = serde_json::from_str(&text).expect("valid record JSON");
        assert_eq!(envelope["api"], "janus", "file {name}");
        let direction = envelope["direction"].as_str().expect("direction");
        let body = &envelope["body"];
        assert!(body.is_object(), "file {name}");

        match direction {
            "in" => {
                let body_text = serde_json::to_string(body).expect("serialize body");
                parse_incoming(&body_text).unwrap_or_else(|err| {
                    panic!("parse_incoming failed for {name}: {err}");
                });
            }
            "out" => {
                assert!(body["janus"].is_string(), "file {name} lacks janus");
                assert!(
                    body["transaction"].is_string(),
                    "file {name} lacks transaction"
                );
            }
            other => panic!("unexpected direction {other} in {name}"),
        }
    }
}
