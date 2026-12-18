//! Deterministic synthetic H.264 and Opus RTP clips for tests.

use std::time::Duration;

use super::packetize::packetize_h264;

const DEFAULT_MTU: usize = 1200;
const SLICES_PER_UNIT: usize = 4;
const VIDEO_SEQ_START: u16 = 65_500;
const AUDIO_SEQ_START: u16 = 65_520;
const VIDEO_TS_START: u32 = u32::MAX - 6_000;
const AUDIO_TS_START: u32 = u32::MAX - 1_920;
const VIDEO_TS_STEP: u32 = 3_000;
const AUDIO_TS_STEP: u32 = 960;
const AUDIO_PACKET_MS: u64 = 20;
const OPUS_TOC_STEREO_20MS: u8 = 0xfc;
const DEFAULT_SEED_FALLBACK: u64 = 0x9e37_79b9_7f4a_7c15;

// Minimal valid baseline PPS: pps_id 0, sps_id 0, CAVLC, single slice group.
const SYNTHETIC_PPS: &[u8] = &[0x68, 0xce, 0x38, 0x80];
const AUD_IDR: &[u8] = &[0x09, 0x10];
const AUD_NON_IDR: &[u8] = &[0x09, 0x30];
const NAL_HEADER_IDR: u8 = 0x65;
const NAL_HEADER_SLICE: u8 = 0x41;
const NAL_HEADER_SPS: u8 = 0x67;

/// The media stream kind of a [`ReplayPacket`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayKind {
    /// An H.264 video RTP payload.
    Video,
    /// An Opus audio RTP payload.
    Audio,
}

/// One RTP payload with its relative send time, for replay tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayPacket {
    /// The relative send time from the start of the clip.
    pub offset: Duration,
    /// The stream kind of the packet.
    pub kind: ReplayKind,
    /// The RTP marker bit.
    pub marker: bool,
    /// The 16-bit RTP sequence number.
    pub seq: u16,
    /// The 32-bit RTP timestamp.
    pub timestamp: u32,
    /// The raw RTP payload bytes.
    pub payload: Vec<u8>,
}

/// Parameters for [`synthetic_clip`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntheticSpec {
    /// The clip duration in seconds.
    pub seconds: u32,
    /// The video frame rate in frames each second.
    pub fps: u32,
    /// The number of video units between keyframes.
    pub gop: u32,
    /// The approximate total byte size of the four IDR slices in a keyframe.
    pub keyframe_bytes: usize,
    /// The approximate total byte size of the four slices in each other unit.
    pub frame_bytes: usize,
    /// Set to `true` to include Opus audio packets.
    pub audio: bool,
    /// The seed for the pseudo-random payload generator.
    pub seed: u64,
}

impl Default for SyntheticSpec {
    fn default() -> Self {
        Self {
            seconds: 5,
            fps: 30,
            gop: 30,
            keyframe_bytes: 20_000,
            frame_bytes: 2_500,
            audio: true,
            seed: 1,
        }
    }
}

struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    fn new(seed: u64) -> Self {
        let state = if seed == 0 {
            DEFAULT_SEED_FALLBACK
        } else {
            seed
        };
        Self { state }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn fill_nonzero(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let bytes = self.next_u64().to_le_bytes();
            for (dst, src) in chunk.iter_mut().zip(bytes) {
                // Keep all bytes nonzero so no start code sequence occurs.
                *dst = if src == 0 { 1 } else { src };
            }
        }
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

    fn write_bits(&mut self, value: u64, count: u32) {
        for shift in (0..count).rev() {
            self.write_bit(((value >> shift) & 1) as u8);
        }
    }

    fn write_ue(&mut self, value: u32) {
        let code_num = u64::from(value) + 1;
        let bits = 64 - code_num.leading_zeros();
        for _ in 0..(bits - 1) {
            self.write_bit(0);
        }
        self.write_bits(code_num, bits);
    }

    fn finish_rbsp(mut self) -> Vec<u8> {
        self.write_bit(1);
        while self.bits_used != 0 {
            self.write_bit(0);
        }
        self.bytes
    }
}

fn add_emulation_prevention(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len() + 4);
    let mut zero_run: u8 = 0;
    for &byte in rbsp {
        if zero_run == 2 && byte <= 3 {
            out.push(0x03);
            zero_run = 0;
        }
        out.push(byte);
        if byte == 0 {
            zero_run = zero_run.saturating_add(1);
        } else {
            zero_run = 0;
        }
    }
    out
}

/// Build a valid H.264 SPS NAL unit (with header byte `0x67`) for 1920 x 1080 video.
///
/// The SPS sets `profile_idc` to 66, constraint flags to `0xc0`, `level_idc` to 40,
/// `frame_mbs_only_flag` to 1, and a bottom crop offset of 4.
pub fn synthetic_sps() -> Vec<u8> {
    let mut writer = BitWriter::new();
    writer.write_bits(66, 8); // profile_idc
    writer.write_bits(0xc0, 8); // constraint flags
    writer.write_bits(40, 8); // level_idc
    writer.write_ue(0); // seq_parameter_set_id
    writer.write_ue(0); // log2_max_frame_num_minus4
    writer.write_ue(0); // pic_order_cnt_type
    writer.write_ue(0); // log2_max_pic_order_cnt_lsb_minus4
    writer.write_ue(1); // max_num_ref_frames
    writer.write_bit(0); // gaps_in_frame_num_value_allowed_flag
    writer.write_ue(119); // pic_width_in_mbs_minus1 (120 * 16 = 1920)
    writer.write_ue(67); // pic_height_in_map_units_minus1 (68 * 16 = 1088)
    writer.write_bit(1); // frame_mbs_only_flag
    writer.write_bit(1); // direct_8x8_inference_flag
    writer.write_bit(1); // frame_cropping_flag
    writer.write_ue(0); // frame_crop_left_offset
    writer.write_ue(0); // frame_crop_right_offset
    writer.write_ue(0); // frame_crop_top_offset
    writer.write_ue(4); // frame_crop_bottom_offset (1088 - 4 * 2 = 1080)
    writer.write_bit(0); // vui_parameters_present_flag

    let rbsp = writer.finish_rbsp();
    let escaped = add_emulation_prevention(&rbsp);
    let mut nal = Vec::with_capacity(1 + escaped.len());
    nal.push(NAL_HEADER_SPS);
    nal.extend_from_slice(&escaped);
    nal
}

fn make_slices(header: u8, total_bytes: usize, rng: &mut XorShift64) -> Vec<Vec<u8>> {
    let base = total_bytes / SLICES_PER_UNIT;
    let rem = total_bytes % SLICES_PER_UNIT;
    let mut slices = Vec::with_capacity(SLICES_PER_UNIT);
    for i in 0..SLICES_PER_UNIT {
        let len = (base + usize::from(i < rem)).max(1);
        let mut nal = vec![0u8; len];
        nal[0] = header;
        rng.fill_nonzero(&mut nal[1..]);
        slices.push(nal);
    }
    slices
}

/// Build a deterministic synthetic clip of H.264 and Opus [`ReplayPacket`] values.
///
/// The output is sorted by `offset`, with video packets before audio packets at an equal
/// offset.
pub fn synthetic_clip(spec: &SyntheticSpec) -> Vec<ReplayPacket> {
    let mut rng = XorShift64::new(spec.seed);
    let mut packets: Vec<ReplayPacket> = Vec::new();
    let sps = synthetic_sps();
    let pps = SYNTHETIC_PPS.to_vec();

    if spec.fps > 0 {
        let total_frames = u64::from(spec.seconds) * u64::from(spec.fps);
        let mut video_seq = VIDEO_SEQ_START;
        let fps = u64::from(spec.fps);
        let gop = u64::from(spec.gop);

        for frame in 0..total_frames {
            let is_keyframe = frame == 0 || (gop > 0 && frame.is_multiple_of(gop));
            let mut nals = Vec::with_capacity(if is_keyframe { 9 } else { 5 });
            if is_keyframe {
                nals.push(AUD_IDR.to_vec());
                nals.push(sps.clone());
                nals.push(pps.clone());
                nals.push(sps.clone());
                nals.push(pps.clone());
                nals.extend(make_slices(NAL_HEADER_IDR, spec.keyframe_bytes, &mut rng));
            } else {
                nals.push(AUD_NON_IDR.to_vec());
                nals.extend(make_slices(NAL_HEADER_SLICE, spec.frame_bytes, &mut rng));
            }

            let offset = Duration::from_millis(frame * 1000 / fps);
            let timestamp = VIDEO_TS_START.wrapping_add((frame as u32).wrapping_mul(VIDEO_TS_STEP));
            for (marker, payload) in packetize_h264(&nals, DEFAULT_MTU) {
                packets.push(ReplayPacket {
                    offset,
                    kind: ReplayKind::Video,
                    marker,
                    seq: video_seq,
                    timestamp,
                    payload,
                });
                video_seq = video_seq.wrapping_add(1);
            }
        }
    }

    if spec.audio {
        let total_audio = u64::from(spec.seconds) * (1000 / AUDIO_PACKET_MS);
        let mut audio_seq = AUDIO_SEQ_START;
        for index in 0..total_audio {
            let len = 3 + (rng.next_u64() as usize % 78);
            let mut payload = vec![0u8; len];
            payload[0] = OPUS_TOC_STEREO_20MS;
            rng.fill_nonzero(&mut payload[1..]);

            let offset = Duration::from_millis(index * AUDIO_PACKET_MS);
            let timestamp = AUDIO_TS_START.wrapping_add((index as u32).wrapping_mul(AUDIO_TS_STEP));
            packets.push(ReplayPacket {
                offset,
                kind: ReplayKind::Audio,
                marker: false,
                seq: audio_seq,
                timestamp,
                payload,
            });
            audio_seq = audio_seq.wrapping_add(1);
        }
    }

    packets.sort_by_key(|packet| (packet.offset, matches!(packet.kind, ReplayKind::Audio)));
    packets
}
