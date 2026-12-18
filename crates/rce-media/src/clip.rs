//! The `.rvclip` format reader, writer, trimmer, stats, and Ogg Opus writer.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::assembler::{
    AssemblerConfig, AssemblerStats, H264Assembler, RtpIn, SeqExtender, TimestampExtender,
};
use crate::error::{MediaError, MediaErrorKind, Stage};
use crate::h264::{AccessUnit, NAL_IDR, NAL_SPS, SpsInfo, nal_type, parse_sps};
use crate::opus::{OpusPacket, OpusPath};

const MAGIC: &[u8; 8] = b"RVCLIP01";
const FORMAT_NAME: &str = "rvclip";
const FORMAT_VERSION: u32 = 1;
const MAX_HEADER_LEN: usize = 4096;
const MAX_PAYLOAD_LEN: usize = 1500;
const KIND_VIDEO: u8 = 1;
const KIND_AUDIO: u8 = 2;
const FLAG_MARKER: u8 = 1 << 0;
const RECORD_HEADER_LEN: usize = 18;

const VIDEO_CODEC: &str = "H264";
const VIDEO_CLOCK_RATE: u32 = 90_000;
const VIDEO_FMTP: &str = "profile-level-id=42e028;packetization-mode=1";
const AUDIO_CODEC: &str = "opus";
const AUDIO_CLOCK_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u8 = 2;

const NAL_STAP_A: u8 = 24;
const NAL_FU_A: u8 = 28;

const OGG_CAPTURE: &[u8; 4] = b"OggS";
const OGG_FLAG_BOS: u8 = 0x02;
const OGG_FLAG_EOS: u8 = 0x04;
const OGG_SERIAL: u32 = 1;
const OGG_VENDOR: &[u8] = b"roku-vision";
const OPUS_FRAME_SAMPLES: u64 = 960;

/// Media stream kind of one clip record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipKind {
    /// Video RTP payload (H.264).
    Video,
    /// Audio RTP payload (Opus).
    Audio,
}

/// One RTP payload record stored in a `.rvclip` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipRecord {
    /// Elapsed offset from the start of the clip.
    pub offset: Duration,
    /// Stream kind (video or audio).
    pub kind: ClipKind,
    /// RTP marker bit.
    pub marker: bool,
    /// 16-bit RTP sequence number.
    pub seq: u16,
    /// 32-bit RTP timestamp.
    pub timestamp: u32,
    /// Raw RTP payload bytes with no RTP header, extension, or pad bytes.
    pub payload: Vec<u8>,
}

/// Video metadata stored in [`ClipHeader`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipVideoHeader {
    /// Video codec name (for example `"H264"`).
    pub codec: String,
    /// Video RTP clock rate in hertz.
    pub clock_rate: u32,
    /// Codec format parameters string.
    pub fmtp: String,
}

/// Audio metadata stored in [`ClipHeader`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipAudioHeader {
    /// Audio codec name (for example `"opus"`).
    pub codec: String,
    /// Audio RTP clock rate in hertz.
    pub clock_rate: u32,
    /// Number of audio channels.
    pub channels: u8,
}

/// JSON header stored at the start of a `.rvclip` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipHeader {
    /// Format identifier (`"rvclip"`).
    pub format: String,
    /// Format version (`1`).
    pub version: u32,
    /// Video track metadata.
    pub video: ClipVideoHeader,
    /// Audio track metadata.
    pub audio: ClipAudioHeader,
}

impl ClipHeader {
    /// Make the default header for an RCE clip from crate constants.
    pub fn rce() -> Self {
        Self {
            format: FORMAT_NAME.to_owned(),
            version: FORMAT_VERSION,
            video: ClipVideoHeader {
                codec: VIDEO_CODEC.to_owned(),
                clock_rate: VIDEO_CLOCK_RATE,
                fmtp: VIDEO_FMTP.to_owned(),
            },
            audio: ClipAudioHeader {
                codec: AUDIO_CODEC.to_owned(),
                clock_rate: AUDIO_CLOCK_RATE,
                channels: AUDIO_CHANNELS,
            },
        }
    }
}

/// Buffered writer for a `.rvclip` file.
#[derive(Debug)]
pub struct ClipWriter {
    writer: BufWriter<File>,
    last_offset_us: Option<u64>,
    count: u64,
}

impl ClipWriter {
    /// Create a new `.rvclip` file and write its header.
    ///
    /// This fails with [`MediaErrorKind::Io`] when the file already exists.
    pub fn create(path: &Path, header: &ClipHeader) -> Result<Self, MediaError> {
        validate_header(header)?;
        let header_bytes = serde_json::to_vec(header)
            .map_err(|err| proto_err("cannot encode the clip header").with_source(err))?;
        if header_bytes.len() > MAX_HEADER_LEN {
            return Err(proto_err("clip header exceeds 4 KiB"));
        }

        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|err| io_err("cannot create the clip file", err))?;
        let mut writer = BufWriter::new(file);

        writer
            .write_all(MAGIC)
            .map_err(|err| io_err("cannot write the clip magic", err))?;
        let len = (header_bytes.len() as u32).to_be_bytes();
        writer
            .write_all(&len)
            .map_err(|err| io_err("cannot write the clip header length", err))?;
        writer
            .write_all(&header_bytes)
            .map_err(|err| io_err("cannot write the clip header", err))?;

        Ok(Self {
            writer,
            last_offset_us: None,
            count: 0,
        })
    }

    /// Write one record with the exact offset that the caller gives.
    ///
    /// This refuses a payload length of 0 or above 1500 bytes, and an offset
    /// below the last written offset.
    pub fn write(&mut self, record: &ClipRecord) -> Result<(), MediaError> {
        let len = record.payload.len();
        if len == 0 || len > MAX_PAYLOAD_LEN {
            return Err(proto_err("clip record payload length is out of range"));
        }
        let offset_us = u64::try_from(record.offset.as_micros())
            .map_err(|_| proto_err("clip record offset is too large"))?;
        if self.last_offset_us.is_some_and(|last| offset_us < last) {
            return Err(proto_err("clip record offset is before the last offset"));
        }

        let kind = match record.kind {
            ClipKind::Video => KIND_VIDEO,
            ClipKind::Audio => KIND_AUDIO,
        };
        let flags = if record.marker { FLAG_MARKER } else { 0 };

        let mut head = [0u8; RECORD_HEADER_LEN];
        head[0..8].copy_from_slice(&offset_us.to_be_bytes());
        head[8] = kind;
        head[9] = flags;
        head[10..12].copy_from_slice(&record.seq.to_be_bytes());
        head[12..16].copy_from_slice(&record.timestamp.to_be_bytes());
        head[16..18].copy_from_slice(&(len as u16).to_be_bytes());

        self.writer
            .write_all(&head)
            .map_err(|err| io_err("cannot write the clip record header", err))?;
        self.writer
            .write_all(&record.payload)
            .map_err(|err| io_err("cannot write the clip record payload", err))?;

        self.last_offset_us = Some(offset_us);
        self.count += 1;
        Ok(())
    }

    /// Flush the file and give the total count of written records.
    pub fn finish(mut self) -> Result<u64, MediaError> {
        self.writer
            .flush()
            .map_err(|err| io_err("cannot flush the clip file", err))?;
        Ok(self.count)
    }
}

/// Buffered reader that yields [`ClipRecord`] values from a `.rvclip` file.
#[derive(Debug)]
pub struct ClipReader {
    reader: BufReader<File>,
    last_offset_us: Option<u64>,
}

impl ClipReader {
    /// Open a `.rvclip` file, check its header, and give the header and reader.
    pub fn open(path: &Path) -> Result<(ClipHeader, Self), MediaError> {
        let file = File::open(path).map_err(|err| io_err("cannot open the clip file", err))?;
        let mut reader = BufReader::new(file);

        let mut magic = [0u8; 8];
        read_exact_checked(&mut reader, &mut magic, "clip file is short at the magic")?;
        if &magic != MAGIC {
            return Err(proto_err("clip file magic is not valid"));
        }

        let mut len_bytes = [0u8; 4];
        read_exact_checked(
            &mut reader,
            &mut len_bytes,
            "clip file is short at the header length",
        )?;
        let header_len = u32::from_be_bytes(len_bytes) as usize;
        if header_len > MAX_HEADER_LEN {
            return Err(proto_err("clip header exceeds 4 KiB"));
        }

        let mut header_bytes = vec![0u8; header_len];
        read_exact_checked(
            &mut reader,
            &mut header_bytes,
            "clip file is short at the header",
        )?;
        let header: ClipHeader = serde_json::from_slice(&header_bytes)
            .map_err(|err| proto_err("clip header JSON is not valid").with_source(err))?;
        validate_header(&header)?;

        Ok((
            header,
            Self {
                reader,
                last_offset_us: None,
            },
        ))
    }

    fn read_record_head(&mut self) -> Result<Option<[u8; RECORD_HEADER_LEN]>, MediaError> {
        let mut buf = [0u8; RECORD_HEADER_LEN];
        let mut filled = 0;
        while filled < RECORD_HEADER_LEN {
            match self.reader.read(&mut buf[filled..]) {
                Ok(0) => {
                    if filled == 0 {
                        return Ok(None);
                    }
                    return Err(proto_err("clip record is short at the end"));
                }
                Ok(n) => filled += n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(io_err("cannot read the clip record header", err)),
            }
        }
        Ok(Some(buf))
    }
}

impl Iterator for ClipReader {
    type Item = Result<ClipRecord, MediaError>;

    fn next(&mut self) -> Option<Self::Item> {
        let head = match self.read_record_head() {
            Ok(Some(head)) => head,
            Ok(None) => return None,
            Err(err) => return Some(Err(err)),
        };

        let offset_us = u64::from_be_bytes(head[0..8].try_into().expect("8 bytes"));
        let kind = match head[8] {
            KIND_VIDEO => ClipKind::Video,
            KIND_AUDIO => ClipKind::Audio,
            _ => return Some(Err(proto_err("clip record kind is not valid"))),
        };
        let flags = head[9];
        if (flags & !FLAG_MARKER) != 0 {
            return Some(Err(proto_err("clip record flags are not valid")));
        }
        let marker = (flags & FLAG_MARKER) != 0;
        let seq = u16::from_be_bytes(head[10..12].try_into().expect("2 bytes"));
        let timestamp = u32::from_be_bytes(head[12..16].try_into().expect("4 bytes"));
        let length = u16::from_be_bytes(head[16..18].try_into().expect("2 bytes")) as usize;

        if length == 0 || length > MAX_PAYLOAD_LEN {
            return Some(Err(proto_err("clip record payload length is out of range")));
        }
        if self.last_offset_us.is_some_and(|last| offset_us < last) {
            return Some(Err(proto_err(
                "clip record offset is before the last offset",
            )));
        }

        let mut payload = vec![0u8; length];
        if let Err(err) = read_exact_checked(
            &mut self.reader,
            &mut payload,
            "clip record is short at the end",
        ) {
            return Some(Err(err));
        }

        self.last_offset_us = Some(offset_us);
        Some(Ok(ClipRecord {
            offset: Duration::from_micros(offset_us),
            kind,
            marker,
            seq,
            timestamp,
            payload,
        }))
    }
}

/// Read a full `.rvclip` file into memory.
pub fn read_clip(path: &Path) -> Result<(ClipHeader, Vec<ClipRecord>), MediaError> {
    let (header, reader) = ClipReader::open(path)?;
    let mut records = Vec::new();
    for item in reader {
        records.push(item?);
    }
    Ok((header, records))
}

/// Write a full `.rvclip` file to a new path.
pub fn write_clip(
    path: &Path,
    header: &ClipHeader,
    records: &[ClipRecord],
) -> Result<(), MediaError> {
    let mut writer = ClipWriter::create(path, header)?;
    for record in records {
        writer.write(record)?;
    }
    writer.finish()?;
    Ok(())
}

/// Assemble recorded RTP packets into H.264 access units and Opus packets.
pub fn assemble_clip(
    records: &[ClipRecord],
    config: AssemblerConfig,
) -> (Vec<AccessUnit>, Vec<OpusPacket>, AssemblerStats) {
    let base = Instant::now();
    let max_hold = config.max_hold;
    let mut assembler = H264Assembler::new(config);
    let mut opus = OpusPath::new();
    let mut video_seq = SeqExtender::new();
    let mut video_ts = TimestampExtender::new();
    let mut audio_seq = SeqExtender::new();
    let mut audio_ts = TimestampExtender::new();
    let mut units = Vec::new();
    let mut audio = Vec::new();
    let mut last_arrival = base;

    for record in records {
        let arrival = base + record.offset;
        last_arrival = arrival;
        units.extend(assembler.handle_timeout(arrival));
        match record.kind {
            ClipKind::Video => {
                let seq = video_seq.extend(record.seq);
                let timestamp = video_ts.extend(record.timestamp);
                units.extend(assembler.push(RtpIn {
                    seq,
                    timestamp,
                    marker: record.marker,
                    payload: &record.payload,
                    arrival,
                }));
            }
            ClipKind::Audio => {
                let seq = audio_seq.extend(record.seq);
                let timestamp = audio_ts.extend(record.timestamp);
                if let Some(pkt) = opus.push(seq, timestamp, &record.payload, arrival) {
                    audio.push(pkt);
                }
            }
        }
    }

    if let Some(far_future) = last_arrival
        .checked_add(max_hold)
        .and_then(|t| t.checked_add(Duration::from_secs(3600)))
    {
        units.extend(assembler.handle_timeout(far_future));
    }
    while let Some(deadline) = assembler.poll_timeout() {
        units.extend(assembler.handle_timeout(deadline));
    }

    (units, audio, assembler.stats())
}

struct VideoUnitSpan {
    timestamp: u32,
    first_idx: usize,
    last_idx: usize,
    marker_idx: Option<usize>,
    start_offset: Duration,
    is_keyframe: bool,
}

/// Keep records from the first keyframe unit at or after `start` up to the last
/// unit that starts before `start + length`, with output offsets from 0.
///
/// A keyframe unit holds an IDR slice (NAL type 5) in at least one packet.
/// A unit is a run of video records with one timestamp. Audio records inside
/// that span stay in the output. Give an empty vector when no keyframe matches.
pub fn trim(records: &[ClipRecord], start: Duration, length: Duration) -> Vec<ClipRecord> {
    let mut video_units: Vec<VideoUnitSpan> = Vec::new();
    for (idx, record) in records.iter().enumerate() {
        if record.kind != ClipKind::Video {
            continue;
        }
        let has_idr = payload_has_idr(&record.payload);
        let marker_idx = record.marker.then_some(idx);
        if let Some(last) = video_units.last_mut()
            && last.timestamp == record.timestamp
        {
            last.last_idx = idx;
            last.is_keyframe |= has_idr;
            if marker_idx.is_some() {
                last.marker_idx = marker_idx;
            }
        } else {
            video_units.push(VideoUnitSpan {
                timestamp: record.timestamp,
                first_idx: idx,
                last_idx: idx,
                marker_idx,
                start_offset: record.offset,
                is_keyframe: has_idr,
            });
        }
    }

    let Some(first_pos) = video_units
        .iter()
        .position(|unit| unit.start_offset >= start && unit.is_keyframe)
    else {
        return Vec::new();
    };

    let limit = start.saturating_add(length);
    let Some(rel_last) = video_units[first_pos..]
        .iter()
        .rposition(|unit| unit.start_offset < limit)
    else {
        return Vec::new();
    };
    let last_pos = first_pos + rel_last;

    let start_idx = video_units[first_pos].first_idx;
    let end_idx = video_units[last_pos]
        .marker_idx
        .unwrap_or(video_units[last_pos].last_idx);
    let base_offset = records[start_idx].offset;

    records[start_idx..=end_idx]
        .iter()
        .map(|record| {
            let mut copy = record.clone();
            copy.offset = copy.offset.saturating_sub(base_offset);
            copy
        })
        .collect()
}

/// Minimum, median, and maximum summary for keyframe intervals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct IntervalStats {
    /// Minimum value.
    pub min: u64,
    /// Median value.
    pub median: u64,
    /// Maximum value.
    pub max: u64,
}

/// Serializable SPS header and cropped frame size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SpsStats {
    /// The `profile_idc` byte.
    pub profile_idc: u8,
    /// The constraint flag byte.
    pub constraint_flags: u8,
    /// The `level_idc` byte.
    pub level_idc: u8,
    /// Display width in pixels.
    pub width: u32,
    /// Display height in pixels.
    pub height: u32,
}

impl From<SpsInfo> for SpsStats {
    fn from(info: SpsInfo) -> Self {
        Self {
            profile_idc: info.profile_idc,
            constraint_flags: info.constraint_flags,
            level_idc: info.level_idc,
            width: info.width,
            height: info.height,
        }
    }
}

/// Summary statistics for a recorded clip.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClipStats {
    /// Count of video RTP records.
    pub video_records: u64,
    /// Count of audio RTP records.
    pub audio_records: u64,
    /// Span from the first record offset to the last record offset, in milliseconds.
    pub duration_ms: u64,
    /// Total bytes of video RTP payloads.
    pub video_payload_bytes: u64,
    /// Count of assembled video access units.
    pub units: u64,
    /// Count of assembled keyframe access units.
    pub keyframes: u64,
    /// Count of assembled keyframes that hold both SPS and PPS.
    pub keyframes_with_parameter_sets: u64,
    /// NAL unit type counts across all assembled video units.
    pub nal_types: BTreeMap<u8, u64>,
    /// Assembled units divided by the video RTP timestamp span in seconds.
    pub frames_per_second: f64,
    /// Keyframe interval in access units, when at least two keyframes exist.
    pub keyframe_interval_units: Option<IntervalStats>,
    /// Keyframe interval in milliseconds of RTP timestamp, when at least two keyframes exist.
    pub keyframe_interval_ms: Option<IntervalStats>,
    /// First decoded SPS from the assembled video units.
    pub sps: Option<SpsStats>,
    /// Total bytes of audio RTP payloads.
    pub audio_payload_bytes: u64,
    /// Count of forward sequence gaps in the video records.
    pub video_seq_gaps: u64,
    /// Count of forward sequence gaps in the audio records.
    pub audio_seq_gaps: u64,
    /// Count of dropped video access units reported by the assembler.
    pub dropped_units: u64,
    /// Count of lost video packets reported by the assembler.
    pub lost_packets: u64,
}

/// Compute [`ClipStats`] for a clip header and its records.
pub fn clip_stats(header: &ClipHeader, records: &[ClipRecord]) -> ClipStats {
    let mut video_records = 0u64;
    let mut audio_records = 0u64;
    let mut video_payload_bytes = 0u64;
    let mut audio_payload_bytes = 0u64;
    let mut video_seq_gaps = 0u64;
    let mut audio_seq_gaps = 0u64;
    let mut video_seq = SeqExtender::new();
    let mut audio_seq = SeqExtender::new();
    let mut last_video_seq: Option<u64> = None;
    let mut last_audio_seq: Option<u64> = None;

    for record in records {
        match record.kind {
            ClipKind::Video => {
                video_records += 1;
                video_payload_bytes += record.payload.len() as u64;
                let seq = video_seq.extend(record.seq);
                if last_video_seq.is_some_and(|prev| seq > prev + 1) {
                    video_seq_gaps += 1;
                }
                last_video_seq = Some(seq);
            }
            ClipKind::Audio => {
                audio_records += 1;
                audio_payload_bytes += record.payload.len() as u64;
                let seq = audio_seq.extend(record.seq);
                if last_audio_seq.is_some_and(|prev| seq > prev + 1) {
                    audio_seq_gaps += 1;
                }
                last_audio_seq = Some(seq);
            }
        }
    }

    let duration_ms = match (records.first(), records.last()) {
        (Some(first), Some(last)) => last.offset.saturating_sub(first.offset).as_millis() as u64,
        _ => 0,
    };

    let (assembled, _audio, asm_stats) = assemble_clip(records, AssemblerConfig::default());
    let units = assembled.len() as u64;
    let mut keyframes = 0u64;
    let mut keyframes_with_parameter_sets = 0u64;
    let mut nal_types: BTreeMap<u8, u64> = BTreeMap::new();
    let mut sps: Option<SpsStats> = None;
    let mut kf_indices: Vec<u64> = Vec::new();
    let mut kf_timestamps: Vec<u64> = Vec::new();

    for (idx, unit) in assembled.iter().enumerate() {
        for &ntype in &unit.nal_types {
            *nal_types.entry(ntype).or_insert(0) += 1;
        }
        if sps.is_none() {
            for nal in unit.nals() {
                if nal_type(nal) == NAL_SPS
                    && let Some(info) = parse_sps(nal)
                {
                    sps = Some(SpsStats::from(info));
                    break;
                }
            }
        }
        if unit.keyframe {
            keyframes += 1;
            if unit.has_sps() && unit.has_pps() {
                keyframes_with_parameter_sets += 1;
            }
            kf_indices.push(idx as u64);
            kf_timestamps.push(unit.timestamp);
        }
    }

    let clock_rate = u64::from(header.video.clock_rate);
    let frames_per_second = match (assembled.first(), assembled.last()) {
        (Some(first), Some(last)) if units >= 2 && clock_rate > 0 => {
            let span = last.timestamp.saturating_sub(first.timestamp);
            if span == 0 {
                0.0
            } else {
                (units as f64) / (span as f64 / clock_rate as f64)
            }
        }
        _ => 0.0,
    };

    let mut unit_intervals: Vec<u64> = kf_indices.windows(2).map(|w| w[1] - w[0]).collect();
    let mut ms_intervals: Vec<u64> = if clock_rate > 0 {
        kf_timestamps
            .windows(2)
            .map(|w| w[1].saturating_sub(w[0]).saturating_mul(1000) / clock_rate)
            .collect()
    } else {
        Vec::new()
    };

    ClipStats {
        video_records,
        audio_records,
        duration_ms,
        video_payload_bytes,
        units,
        keyframes,
        keyframes_with_parameter_sets,
        nal_types,
        frames_per_second,
        keyframe_interval_units: interval_stats(&mut unit_intervals),
        keyframe_interval_ms: interval_stats(&mut ms_intervals),
        sps,
        audio_payload_bytes,
        video_seq_gaps,
        audio_seq_gaps,
        dropped_units: asm_stats.dropped_units,
        lost_packets: asm_stats.lost_packets,
    }
}

/// Write the Opus audio records of a clip as an Ogg Opus stream.
///
/// The first page holds `OpusHead` with the start-of-stream flag (BOS). The
/// second page holds `OpusTags`. Each accepted audio packet goes on its own
/// page, with the end-of-stream flag on the last page. Give the packet count.
pub fn write_ogg_opus(records: &[ClipRecord], out: &mut impl Write) -> io::Result<u64> {
    let base = Instant::now();
    let mut opus = OpusPath::new();
    let mut seq_ext = SeqExtender::new();
    let mut ts_ext = TimestampExtender::new();
    let mut packets: Vec<OpusPacket> = Vec::new();

    for record in records {
        if record.kind != ClipKind::Audio {
            continue;
        }
        let seq = seq_ext.extend(record.seq);
        let timestamp = ts_ext.extend(record.timestamp);
        if let Some(pkt) = opus.push(seq, timestamp, &record.payload, base + record.offset) {
            packets.push(pkt);
        }
    }

    let opus_head = build_opus_head();
    let opus_tags = build_opus_tags();
    write_ogg_page(out, OGG_FLAG_BOS, 0, 0, &opus_head)?;

    if packets.is_empty() {
        write_ogg_page(out, OGG_FLAG_EOS, 0, 1, &opus_tags)?;
        return Ok(0);
    }

    write_ogg_page(out, 0, 0, 1, &opus_tags)?;

    let first_ts = packets[0].timestamp;
    let mut prev_granule = 0u64;
    let last_index = packets.len() - 1;
    for (idx, pkt) in packets.iter().enumerate() {
        let delta = pkt.timestamp.saturating_sub(first_ts);
        let granule = delta.saturating_add(OPUS_FRAME_SAMPLES).max(prev_granule);
        prev_granule = granule;
        let flags = if idx == last_index { OGG_FLAG_EOS } else { 0 };
        write_ogg_page(out, flags, granule, (idx + 2) as u32, &pkt.data)?;
    }

    Ok(packets.len() as u64)
}

fn build_opus_head() -> [u8; 19] {
    let mut head = [0u8; 19];
    head[0..8].copy_from_slice(b"OpusHead");
    head[8] = 1; // version
    head[9] = AUDIO_CHANNELS;
    head[10..12].copy_from_slice(&0u16.to_le_bytes()); // pre-skip
    head[12..16].copy_from_slice(&AUDIO_CLOCK_RATE.to_le_bytes());
    head[16..18].copy_from_slice(&0i16.to_le_bytes()); // output gain
    head[18] = 0; // channel mapping family
    head
}

fn build_opus_tags() -> Vec<u8> {
    let mut tags = Vec::with_capacity(8 + 4 + OGG_VENDOR.len() + 4);
    tags.extend_from_slice(b"OpusTags");
    tags.extend_from_slice(&(OGG_VENDOR.len() as u32).to_le_bytes());
    tags.extend_from_slice(OGG_VENDOR);
    tags.extend_from_slice(&0u32.to_le_bytes());
    tags
}

fn write_ogg_page(
    out: &mut impl Write,
    header_type: u8,
    granule_position: u64,
    page_sequence: u32,
    payload: &[u8],
) -> io::Result<()> {
    let full_segments = payload.len() / 255;
    let segment_count = full_segments + 1;
    if segment_count > 255 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ogg packet exceeds one page",
        ));
    }

    let mut page = Vec::with_capacity(27 + segment_count + payload.len());
    page.extend_from_slice(OGG_CAPTURE);
    page.push(0); // stream structure version
    page.push(header_type);
    page.extend_from_slice(&granule_position.to_le_bytes());
    page.extend_from_slice(&OGG_SERIAL.to_le_bytes());
    page.extend_from_slice(&page_sequence.to_le_bytes());
    page.extend_from_slice(&0u32.to_le_bytes()); // CRC placeholder
    page.push(segment_count as u8);
    page.extend(std::iter::repeat_n(255, full_segments));
    page.push((payload.len() % 255) as u8);
    page.extend_from_slice(payload);

    let crc = ogg_crc(&page);
    page[22..26].copy_from_slice(&crc.to_le_bytes());
    out.write_all(&page)
}

fn ogg_crc(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &byte in data {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            if (crc & 0x8000_0000) != 0 {
                crc = (crc << 1) ^ 0x04c1_1db7;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn payload_has_idr(payload: &[u8]) -> bool {
    match nal_type(payload) {
        NAL_IDR => true,
        NAL_STAP_A => {
            let mut offset = 1;
            while offset + 2 <= payload.len() {
                let size = u16::from_be_bytes([payload[offset], payload[offset + 1]]) as usize;
                offset += 2;
                if size == 0 || offset + size > payload.len() {
                    break;
                }
                if nal_type(&payload[offset..offset + size]) == NAL_IDR {
                    return true;
                }
                offset += size;
            }
            false
        }
        NAL_FU_A => {
            payload.len() >= 2 && (payload[1] & 0x80) != 0 && (payload[1] & 0x1f) == NAL_IDR
        }
        _ => false,
    }
}

fn interval_stats(values: &mut [u64]) -> Option<IntervalStats> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let min = values[0];
    let max = values[values.len() - 1];
    let mid = values.len() / 2;
    let median = if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2
    };
    Some(IntervalStats { min, median, max })
}

fn validate_header(header: &ClipHeader) -> Result<(), MediaError> {
    if header.format != FORMAT_NAME {
        return Err(proto_err("clip header format is not valid"));
    }
    if header.version != FORMAT_VERSION {
        return Err(proto_err("clip header version is not supported"));
    }
    Ok(())
}

fn read_exact_checked(
    reader: &mut impl Read,
    buf: &mut [u8],
    eof_message: &str,
) -> Result<(), MediaError> {
    match reader.read_exact(buf) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Err(proto_err(eof_message)),
        Err(err) => Err(io_err("cannot read the clip file", err)),
    }
}

fn io_err(message: &str, source: io::Error) -> MediaError {
    MediaError::new(MediaErrorKind::Io, Stage::Media, message).with_source(source)
}

fn proto_err(message: impl Into<String>) -> MediaError {
    MediaError::new(MediaErrorKind::Protocol, Stage::Media, message)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::h264::{NAL_AUD, NAL_PPS, NAL_SLICE};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let name = format!("rce-media-clip-test-{}-{id}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn file(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    struct BitWriter {
        bytes: Vec<u8>,
        current: u8,
        bits_used: u8,
    }

    impl BitWriter {
        fn new() -> Self {
            Self {
                bytes: Vec::new(),
                current: 0,
                bits_used: 0,
            }
        }

        fn write_bit(&mut self, bit: u8) {
            self.current = (self.current << 1) | (bit & 1);
            self.bits_used += 1;
            if self.bits_used == 8 {
                self.bytes.push(self.current);
                self.current = 0;
                self.bits_used = 0;
            }
        }

        fn write_bits(&mut self, value: u32, count: u8) {
            for shift in (0..count).rev() {
                self.write_bit(((value >> shift) & 1) as u8);
            }
        }

        fn write_ue(&mut self, value: u32) {
            let code = value + 1;
            let bit_len = 32 - code.leading_zeros() as u8;
            for _ in 0..(bit_len - 1) {
                self.write_bit(0);
            }
            self.write_bits(code, bit_len);
        }

        fn finish_rbsp(mut self) -> Vec<u8> {
            self.write_bit(1);
            while self.bits_used != 0 {
                self.write_bit(0);
            }
            self.bytes
        }
    }

    fn synthetic_sps() -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_bits(66, 8);
        w.write_bits(0xc0, 8);
        w.write_bits(40, 8);
        w.write_ue(0);
        w.write_ue(0);
        w.write_ue(0);
        w.write_ue(0);
        w.write_ue(1);
        w.write_bit(0);
        w.write_ue(119);
        w.write_ue(67);
        w.write_bit(1);
        w.write_bit(1);
        w.write_bit(1);
        w.write_ue(0);
        w.write_ue(0);
        w.write_ue(0);
        w.write_ue(4);
        let mut nal = vec![0x67];
        nal.extend_from_slice(&w.finish_rbsp());
        nal
    }

    fn packetize_stap_a(nals: &[&[u8]]) -> Vec<u8> {
        let mut out = vec![0x78];
        for nal in nals {
            out.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            out.extend_from_slice(nal);
        }
        out
    }

    fn packetize_fu_a(nal: &[u8], mtu: usize) -> Vec<Vec<u8>> {
        let header = nal[0];
        let indicator = (header & 0xe0) | NAL_FU_A;
        let ntype = header & 0x1f;
        let body = &nal[1..];
        let chunk_size = mtu - 2;
        let total = body.len().div_ceil(chunk_size);
        let mut out = Vec::with_capacity(total);
        for (i, chunk) in body.chunks(chunk_size).enumerate() {
            let mut fu_header = ntype;
            if i == 0 {
                fu_header |= 0x80;
            }
            if i + 1 == total {
                fu_header |= 0x40;
            }
            let mut pkt = Vec::with_capacity(2 + chunk.len());
            pkt.push(indicator);
            pkt.push(fu_header);
            pkt.extend_from_slice(chunk);
            out.push(pkt);
        }
        out
    }

    fn raw_file_with_header(magic: &[u8], header_len: u32, header: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(magic);
        out.extend_from_slice(&header_len.to_be_bytes());
        out.extend_from_slice(header);
        out.extend_from_slice(body);
        out
    }

    fn encode_raw_record(
        offset_us: u64,
        kind: u8,
        flags: u8,
        seq: u16,
        ts: u32,
        len: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&offset_us.to_be_bytes());
        out.push(kind);
        out.push(flags);
        out.extend_from_slice(&seq.to_be_bytes());
        out.extend_from_slice(&ts.to_be_bytes());
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn build_sample_clip() -> Vec<ClipRecord> {
        let sps = synthetic_sps();
        let pps = vec![0x68, 0xce, 0x38, 0x80];
        let aud = vec![0x09, 0x10];
        let mut idr = vec![0x65];
        idr.extend(std::iter::repeat_n(0xaa, 60));
        let slice = vec![0x41, 0x9a, 0x01, 0x02];

        let mut records = Vec::new();
        let mut vseq = 65_534u16;
        let mut aseq = 10u16;

        // Unit 0: keyframe at t=0, ts=0 (STAP-A + 2 FU-A packets).
        let stap = packetize_stap_a(&[&aud, &sps, &pps]);
        let fus = packetize_fu_a(&idr, 35);
        assert_eq!(fus.len(), 2);
        records.push(ClipRecord {
            offset: Duration::from_millis(0),
            kind: ClipKind::Video,
            marker: false,
            seq: vseq,
            timestamp: 0,
            payload: stap.clone(),
        });
        vseq = vseq.wrapping_add(1);
        records.push(ClipRecord {
            offset: Duration::from_millis(1),
            kind: ClipKind::Video,
            marker: false,
            seq: vseq,
            timestamp: 0,
            payload: fus[0].clone(),
        });
        vseq = vseq.wrapping_add(1);
        records.push(ClipRecord {
            offset: Duration::from_millis(2),
            kind: ClipKind::Video,
            marker: true,
            seq: vseq,
            timestamp: 0,
            payload: fus[1].clone(),
        });
        vseq = vseq.wrapping_add(1);

        // Audio at t=20ms.
        records.push(ClipRecord {
            offset: Duration::from_millis(20),
            kind: ClipKind::Audio,
            marker: false,
            seq: aseq,
            timestamp: 960,
            payload: vec![0xfc, 1, 2, 3],
        });
        aseq += 1;

        // Unit 1: P-frame at t=33ms, ts=3000.
        records.push(ClipRecord {
            offset: Duration::from_millis(33),
            kind: ClipKind::Video,
            marker: false,
            seq: vseq,
            timestamp: 3000,
            payload: aud.clone(),
        });
        vseq = vseq.wrapping_add(1);
        records.push(ClipRecord {
            offset: Duration::from_millis(34),
            kind: ClipKind::Video,
            marker: true,
            seq: vseq,
            timestamp: 3000,
            payload: slice.clone(),
        });
        vseq = vseq.wrapping_add(1);

        // Audio at t=40ms.
        records.push(ClipRecord {
            offset: Duration::from_millis(40),
            kind: ClipKind::Audio,
            marker: false,
            seq: aseq,
            timestamp: 1920,
            payload: vec![0xfc, 4, 5],
        });
        aseq += 1;

        // Unit 2: P-frame at t=66ms, ts=6000.
        records.push(ClipRecord {
            offset: Duration::from_millis(66),
            kind: ClipKind::Video,
            marker: true,
            seq: vseq,
            timestamp: 6000,
            payload: packetize_stap_a(&[&aud, &slice]),
        });
        vseq = vseq.wrapping_add(1);

        // Unit 3: keyframe at t=100ms, ts=9000.
        records.push(ClipRecord {
            offset: Duration::from_millis(100),
            kind: ClipKind::Video,
            marker: false,
            seq: vseq,
            timestamp: 9000,
            payload: stap,
        });
        vseq = vseq.wrapping_add(1);
        records.push(ClipRecord {
            offset: Duration::from_millis(101),
            kind: ClipKind::Video,
            marker: true,
            seq: vseq,
            timestamp: 9000,
            payload: idr,
        });

        // Audio at t=102ms.
        records.push(ClipRecord {
            offset: Duration::from_millis(102),
            kind: ClipKind::Audio,
            marker: false,
            seq: aseq,
            timestamp: 2880,
            payload: vec![0xfc, 6],
        });

        records
    }

    #[test]
    fn write_and_read_round_trip() {
        let dir = TempDir::new();
        let path = dir.file("roundtrip.rvclip");
        let header = ClipHeader::rce();
        let records = build_sample_clip();

        write_clip(&path, &header, &records).expect("write clip");
        let (read_header, read_records) = read_clip(&path).expect("read clip");
        assert_eq!(read_header, header);
        assert_eq!(read_records, records);
    }

    #[test]
    fn writer_refuses_existing_file_and_bad_records() {
        let dir = TempDir::new();
        let path = dir.file("exists.rvclip");
        let header = ClipHeader::rce();
        write_clip(&path, &header, &[]).expect("initial write");

        let err = ClipWriter::create(&path, &header).expect_err("must refuse existing");
        assert_eq!(err.kind(), MediaErrorKind::Io);
        assert_eq!(err.stage(), Stage::Media);

        let path2 = dir.file("bad.rvclip");
        let mut writer = ClipWriter::create(&path2, &header).expect("create");
        let empty = ClipRecord {
            offset: Duration::from_millis(10),
            kind: ClipKind::Audio,
            marker: false,
            seq: 1,
            timestamp: 0,
            payload: Vec::new(),
        };
        assert_eq!(
            writer.write(&empty).unwrap_err().kind(),
            MediaErrorKind::Protocol
        );

        let too_big = ClipRecord {
            offset: Duration::from_millis(10),
            kind: ClipKind::Video,
            marker: true,
            seq: 1,
            timestamp: 0,
            payload: vec![1; 1501],
        };
        assert_eq!(
            writer.write(&too_big).unwrap_err().kind(),
            MediaErrorKind::Protocol
        );

        let ok = ClipRecord {
            offset: Duration::from_millis(10),
            kind: ClipKind::Video,
            marker: true,
            seq: 1,
            timestamp: 0,
            payload: vec![1; 1500],
        };
        writer.write(&ok).expect("valid record");

        let backward = ClipRecord {
            offset: Duration::from_millis(9),
            kind: ClipKind::Video,
            marker: true,
            seq: 2,
            timestamp: 3000,
            payload: vec![1],
        };
        assert_eq!(
            writer.write(&backward).unwrap_err().kind(),
            MediaErrorKind::Protocol
        );
        assert_eq!(writer.finish().expect("finish"), 1);
    }

    #[test]
    fn reader_refuses_each_invalid_input() {
        let dir = TempDir::new();
        let valid_header = serde_json::to_vec(&ClipHeader::rce()).expect("json");

        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "wrong_magic",
                raw_file_with_header(b"BADMAGIC", valid_header.len() as u32, &valid_header, &[]),
            ),
            (
                "header_too_large",
                raw_file_with_header(MAGIC, 4097, &vec![b' '; 4097], &[]),
            ),
            ("unknown_field", {
                let bad = br#"{"format":"rvclip","version":1,"extra":true,"video":{"codec":"H264","clock_rate":90000,"fmtp":"x"},"audio":{"codec":"opus","clock_rate":48000,"channels":2}}"#;
                raw_file_with_header(MAGIC, bad.len() as u32, bad, &[])
            }),
            ("wrong_version", {
                let bad = br#"{"format":"rvclip","version":2,"video":{"codec":"H264","clock_rate":90000,"fmtp":"x"},"audio":{"codec":"opus","clock_rate":48000,"channels":2}}"#;
                raw_file_with_header(MAGIC, bad.len() as u32, bad, &[])
            }),
            (
                "bad_kind",
                raw_file_with_header(
                    MAGIC,
                    valid_header.len() as u32,
                    &valid_header,
                    &encode_raw_record(0, 3, 0, 1, 0, 1, &[0xaa]),
                ),
            ),
            (
                "bad_flag",
                raw_file_with_header(
                    MAGIC,
                    valid_header.len() as u32,
                    &valid_header,
                    &encode_raw_record(0, 1, 0x02, 1, 0, 1, &[0xaa]),
                ),
            ),
            (
                "len_zero",
                raw_file_with_header(
                    MAGIC,
                    valid_header.len() as u32,
                    &valid_header,
                    &encode_raw_record(0, 1, 0, 1, 0, 0, &[]),
                ),
            ),
            (
                "len_1501",
                raw_file_with_header(
                    MAGIC,
                    valid_header.len() as u32,
                    &valid_header,
                    &encode_raw_record(0, 1, 0, 1, 0, 1501, &vec![0xaa; 1501]),
                ),
            ),
            ("offset_back", {
                let mut body = encode_raw_record(100, 1, 0, 1, 0, 1, &[0xaa]);
                body.extend_from_slice(&encode_raw_record(99, 1, 0, 2, 0, 1, &[0xbb]));
                raw_file_with_header(MAGIC, valid_header.len() as u32, &valid_header, &body)
            }),
            (
                "short_last_record",
                raw_file_with_header(
                    MAGIC,
                    valid_header.len() as u32,
                    &valid_header,
                    &encode_raw_record(0, 1, 0, 1, 0, 4, &[0xaa, 0xbb]),
                ),
            ),
            (
                "short_last_header",
                raw_file_with_header(MAGIC, valid_header.len() as u32, &valid_header, &[0u8; 5]),
            ),
        ];

        for (name, bytes) in cases {
            let path = dir.file(name);
            fs::write(&path, bytes).expect("write bad clip");
            let err = read_clip(&path).expect_err(name);
            assert_eq!(err.kind(), MediaErrorKind::Protocol, "case {name}");
            assert_eq!(err.stage(), Stage::Media, "case {name}");
        }
    }

    #[test]
    fn trim_starts_at_keyframe_and_keeps_audio_in_span() {
        let records = build_sample_clip();
        // Start at 10ms skips unit 0 (t=0), unit 1 (P), unit 2 (P); first keyframe is unit 3 at 100ms.
        let trimmed = trim(
            &records,
            Duration::from_millis(10),
            Duration::from_millis(200),
        );
        assert_eq!(trimmed.len(), 2); // STAP-A at 100ms and IDR at 101ms
        assert_eq!(trimmed[0].offset, Duration::ZERO);
        assert_eq!(trimmed[1].offset, Duration::from_millis(1));
        assert!(trimmed[1].marker);

        // Start at 0, length 50ms keeps unit 0 (0..2ms), audio (20ms), unit 1 (33..34ms).
        let trimmed2 = trim(&records, Duration::ZERO, Duration::from_millis(50));
        assert_eq!(trimmed2.len(), 6);
        assert_eq!(trimmed2[0].offset, Duration::ZERO);
        assert_eq!(trimmed2[3].kind, ClipKind::Audio);
        assert_eq!(trimmed2[3].offset, Duration::from_millis(20));
        assert_eq!(trimmed2[5].offset, Duration::from_millis(34));
        assert!(trimmed2[5].marker);

        // No keyframe at or after 200ms gives empty.
        assert!(trim(&records, Duration::from_millis(200), Duration::from_secs(1)).is_empty());
    }

    #[test]
    fn assemble_and_stats_for_sample_clip() {
        let header = ClipHeader::rce();
        let records = build_sample_clip();
        let (units, audio, asm_stats) = assemble_clip(&records, AssemblerConfig::default());
        assert_eq!(units.len(), 4);
        assert_eq!(audio.len(), 3);
        assert_eq!(asm_stats.keyframes, 2);
        assert_eq!(asm_stats.dropped_units, 0);

        let stats = clip_stats(&header, &records);
        assert_eq!(stats.video_records, 8);
        assert_eq!(stats.audio_records, 3);
        assert_eq!(stats.duration_ms, 102);
        assert_eq!(stats.units, 4);
        assert_eq!(stats.keyframes, 2);
        assert_eq!(stats.keyframes_with_parameter_sets, 2);
        assert_eq!(stats.nal_types.get(&NAL_AUD), Some(&4));
        assert_eq!(stats.nal_types.get(&NAL_SPS), Some(&2));
        assert_eq!(stats.nal_types.get(&NAL_PPS), Some(&2));
        assert_eq!(stats.nal_types.get(&NAL_IDR), Some(&2));
        assert_eq!(stats.nal_types.get(&NAL_SLICE), Some(&2));
        assert_eq!(
            stats.keyframe_interval_units,
            Some(IntervalStats {
                min: 3,
                median: 3,
                max: 3,
            })
        );
        assert_eq!(
            stats.keyframe_interval_ms,
            Some(IntervalStats {
                min: 100,
                median: 100,
                max: 100,
            })
        );
        assert_eq!(
            stats.sps,
            Some(SpsStats {
                profile_idc: 66,
                constraint_flags: 0xc0,
                level_idc: 40,
                width: 1920,
                height: 1080,
            })
        );
        assert_eq!(stats.audio_payload_bytes, 4 + 3 + 2);
        assert_eq!(stats.video_seq_gaps, 0);
        assert_eq!(stats.audio_seq_gaps, 0);
        assert_eq!(stats.dropped_units, 0);
        assert_eq!(stats.lost_packets, 0);
        assert!((stats.frames_per_second - 40.0).abs() < 0.01);
    }

    #[test]
    fn clip_stats_counts_lost_video_packet_and_gap() {
        let header = ClipHeader::rce();
        let mut records = build_sample_clip();
        // Remove the first packet of unit 1 (the AUD at t=33ms).
        let drop_pos = records
            .iter()
            .position(|r| r.kind == ClipKind::Video && r.offset == Duration::from_millis(33))
            .expect("unit 1 AUD");
        records.remove(drop_pos);

        let stats = clip_stats(&header, &records);
        assert_eq!(stats.video_seq_gaps, 1);
        assert_eq!(stats.dropped_units, 1);
        assert_eq!(stats.lost_packets, 1);
        assert_eq!(stats.units, 2); // unit 0 and unit 3 (unit 2 skipped during keyframe wait)
    }

    fn parse_ogg_pages(mut bytes: &[u8]) -> Vec<(u8, u64, u32, Vec<u8>)> {
        let mut pages = Vec::new();
        while !bytes.is_empty() {
            assert_eq!(&bytes[0..4], b"OggS");
            let flags = bytes[5];
            let granule = u64::from_le_bytes(bytes[6..14].try_into().expect("8 bytes"));
            let seq = u32::from_le_bytes(bytes[18..22].try_into().expect("4 bytes"));
            let stored_crc = u32::from_le_bytes(bytes[22..26].try_into().expect("4 bytes"));
            let seg_count = bytes[26] as usize;
            let body_len: usize = bytes[27..27 + seg_count].iter().map(|&b| b as usize).sum();
            let page_len = 27 + seg_count + body_len;

            let mut check = bytes[..page_len].to_vec();
            check[22..26].copy_from_slice(&0u32.to_le_bytes());
            assert_eq!(ogg_crc(&check), stored_crc, "CRC mismatch on page {seq}");

            let body = bytes[27 + seg_count..page_len].to_vec();
            pages.push((flags, granule, seq, body));
            bytes = &bytes[page_len..];
        }
        pages
    }

    #[test]
    fn write_ogg_opus_builds_valid_pages() {
        let records = build_sample_clip();
        let mut out = Vec::new();
        let count = write_ogg_opus(&records, &mut out).expect("write ogg");
        assert_eq!(count, 3);

        let pages = parse_ogg_pages(&out);
        assert_eq!(pages.len(), 5);

        assert_eq!(pages[0].0, OGG_FLAG_BOS);
        assert_eq!(pages[0].1, 0);
        assert!(pages[0].3.starts_with(b"OpusHead"));

        assert_eq!(pages[1].0, 0);
        assert_eq!(pages[1].1, 0);
        assert!(pages[1].3.starts_with(b"OpusTags"));

        assert_eq!(pages[2].1, 960);
        assert_eq!(pages[3].1, 1920);
        assert_eq!(pages[4].1, 2880);
        assert_eq!(pages[4].0, OGG_FLAG_EOS);
        for (idx, page) in pages.iter().enumerate() {
            assert_eq!(page.2, idx as u32);
        }

        // Empty audio produces header pages with EOS on OpusTags.
        let mut empty_out = Vec::new();
        assert_eq!(write_ogg_opus(&[], &mut empty_out).expect("empty"), 0);
        let empty_pages = parse_ogg_pages(&empty_out);
        assert_eq!(empty_pages.len(), 2);
        assert_eq!(empty_pages[1].0, OGG_FLAG_EOS);
    }
}
