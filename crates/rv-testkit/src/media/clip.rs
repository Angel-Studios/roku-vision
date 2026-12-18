//! Standalone `.rvclip` reader for replay tests and the stand-in.
//!
//! This reader implements the clip layout of the `rce-media` recorder with no dependency
//! on `rce-media`.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use super::synthetic::{ReplayKind, ReplayPacket};

const MAGIC: &[u8; 8] = b"RVCLIP01";
const MAX_HEADER_BYTES: usize = 4096;
const RECORD_HEADER_BYTES: usize = 18;
const MAX_PAYLOAD_BYTES: usize = 1500;
const KIND_VIDEO: u8 = 1;
const KIND_AUDIO: u8 = 2;
const FLAG_MARKER: u8 = 1;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn read_exact_invalid<R: Read>(reader: &mut R, buf: &mut [u8], message: &str) -> io::Result<()> {
    reader.read_exact(buf).map_err(|err| {
        if err.kind() == io::ErrorKind::UnexpectedEof {
            invalid(message)
        } else {
            err
        }
    })
}

/// Read all RTP replay packets from a `.rvclip` file at `path`.
///
/// # Errors
///
/// Return an I/O error if the file cannot open or read, or `InvalidData` if the file
/// breaks the `.rvclip` layout rules.
pub fn read_replay_clip(path: &Path) -> io::Result<Vec<ReplayPacket>> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);

    let mut magic = [0u8; 8];
    read_exact_invalid(&mut reader, &mut magic, "short clip magic")?;
    if &magic != MAGIC {
        return Err(invalid("wrong clip magic"));
    }

    let mut len_buf = [0u8; 4];
    read_exact_invalid(&mut reader, &mut len_buf, "short clip header length")?;
    let header_len = u32::from_be_bytes(len_buf) as usize;
    if header_len > MAX_HEADER_BYTES {
        return Err(invalid("clip header length exceeds 4 KiB"));
    }

    let mut header_buf = vec![0u8; header_len];
    read_exact_invalid(&mut reader, &mut header_buf, "short clip header")?;
    let header_str =
        std::str::from_utf8(&header_buf).map_err(|_| invalid("clip header is not UTF-8"))?;
    let _: Value =
        serde_json::from_str(header_str).map_err(|_| invalid("clip header is not valid JSON"))?;

    let mut packets = Vec::new();
    let mut prev_offset_us: Option<u64> = None;
    let mut rec_buf = [0u8; RECORD_HEADER_BYTES];

    loop {
        let first = reader.read(&mut rec_buf[..1])?;
        if first == 0 {
            break;
        }
        read_exact_invalid(&mut reader, &mut rec_buf[1..], "short clip record header")?;

        let offset_us = u64::from_be_bytes([
            rec_buf[0], rec_buf[1], rec_buf[2], rec_buf[3], rec_buf[4], rec_buf[5], rec_buf[6],
            rec_buf[7],
        ]);
        if let Some(prev) = prev_offset_us
            && offset_us < prev
        {
            return Err(invalid("clip record offset moved backward"));
        }
        prev_offset_us = Some(offset_us);

        let kind = match rec_buf[8] {
            KIND_VIDEO => ReplayKind::Video,
            KIND_AUDIO => ReplayKind::Audio,
            _ => return Err(invalid("unknown clip record kind")),
        };

        let flags = rec_buf[9];
        if flags & !FLAG_MARKER != 0 {
            return Err(invalid("unknown clip record flag bit"));
        }
        let marker = (flags & FLAG_MARKER) != 0;

        let seq = u16::from_be_bytes([rec_buf[10], rec_buf[11]]);
        let timestamp = u32::from_be_bytes([rec_buf[12], rec_buf[13], rec_buf[14], rec_buf[15]]);
        let payload_len = u16::from_be_bytes([rec_buf[16], rec_buf[17]]) as usize;
        if payload_len == 0 || payload_len > MAX_PAYLOAD_BYTES {
            return Err(invalid("clip record length out of range"));
        }

        let mut payload = vec![0u8; payload_len];
        read_exact_invalid(&mut reader, &mut payload, "short clip record payload")?;

        packets.push(ReplayPacket {
            offset: Duration::from_micros(offset_us),
            kind,
            marker,
            seq,
            timestamp,
            payload,
        });
    }

    Ok(packets)
}

/// Read the recorded 15 s live clip into replay packets.
///
/// # Panics
///
/// Panic if the embedded test clip file cannot read or fails validation.
#[must_use]
pub fn live_clip_packets() -> Vec<ReplayPacket> {
    read_replay_clip(&crate::media_clip_path()).expect("read recorded live clip")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::ErrorKind;

    use serde_json::Value;
    use tempfile::TempDir;

    use super::*;

    fn valid_clip_bytes(records: &[u8]) -> Vec<u8> {
        let header = br#"{"format":"rvclip","version":1}"#;
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(header.len() as u32).to_be_bytes());
        out.extend_from_slice(header);
        out.extend_from_slice(records);
        out
    }

    fn make_record(offset_us: u64, kind: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut rec = Vec::new();
        rec.extend_from_slice(&offset_us.to_be_bytes());
        rec.push(kind);
        rec.push(flags);
        rec.extend_from_slice(&1u16.to_be_bytes());
        rec.extend_from_slice(&90_000u32.to_be_bytes());
        rec.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        rec.extend_from_slice(payload);
        rec
    }

    #[test]
    fn live_clip_counts_match_stats_json() {
        let stats_path = crate::media_clip_path()
            .parent()
            .expect("clip parent")
            .join("clip-stats.json");
        let stats: Value =
            serde_json::from_str(&fs::read_to_string(stats_path).expect("read stats"))
                .expect("valid stats json");
        let packets = live_clip_packets();
        let video = packets
            .iter()
            .filter(|pkt| pkt.kind == ReplayKind::Video)
            .count() as u64;
        let audio = packets
            .iter()
            .filter(|pkt| pkt.kind == ReplayKind::Audio)
            .count() as u64;
        assert_eq!(video, stats["video_records"].as_u64().unwrap());
        assert_eq!(audio, stats["audio_records"].as_u64().unwrap());
    }

    #[test]
    fn refuses_each_invalid_clip_form() {
        let dir = TempDir::new().expect("tempdir");
        let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();

        // Wrong magic.
        cases.push(("wrong_magic", b"BADMAGIC\x00\x00\x00\x02{}".to_vec()));

        // Header above 4 KiB.
        let mut big_hdr = MAGIC.to_vec();
        big_hdr.extend_from_slice(&(4097u32).to_be_bytes());
        big_hdr.extend(std::iter::repeat_n(b' ', 4097));
        cases.push(("big_header", big_hdr));

        // Invalid JSON header.
        let mut bad_json = MAGIC.to_vec();
        bad_json.extend_from_slice(&3u32.to_be_bytes());
        bad_json.extend_from_slice(b"{no");
        cases.push(("bad_json", bad_json));

        // Unknown kind.
        cases.push(("bad_kind", valid_clip_bytes(&make_record(0, 3, 0, &[1]))));

        // Bad flag bit.
        cases.push(("bad_flag", valid_clip_bytes(&make_record(0, 1, 2, &[1]))));

        // Length 0.
        cases.push(("len_zero", valid_clip_bytes(&make_record(0, 1, 0, &[]))));

        // Length above 1500.
        cases.push((
            "len_too_big",
            valid_clip_bytes(&make_record(0, 1, 0, &[0u8; 1501])),
        ));

        // Offset goes backward.
        let mut back = make_record(100, 1, 0, &[1]);
        back.extend_from_slice(&make_record(99, 1, 0, &[2]));
        cases.push(("offset_back", valid_clip_bytes(&back)));

        // Short record header.
        cases.push(("short_hdr", valid_clip_bytes(&[0u8; 5])));

        // Short record payload.
        let mut short_pay = make_record(0, 1, 0, &[1, 2, 3]);
        short_pay.pop();
        cases.push(("short_payload", valid_clip_bytes(&short_pay)));

        for (name, bytes) in cases {
            let path = dir.path().join(format!("{name}.rvclip"));
            fs::write(&path, bytes).expect("write test clip");
            let err = read_replay_clip(&path).expect_err(name);
            assert_eq!(err.kind(), ErrorKind::InvalidData, "case {name}");
        }
    }
}
