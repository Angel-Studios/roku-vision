//! H.264 NAL constants, SPS decode helpers, and the Annex-B access unit type.

use std::time::Instant;

/// Four-byte Annex-B start code placed before each NAL unit.
pub(crate) const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Non-IDR coded slice NAL unit type.
pub const NAL_SLICE: u8 = 1;
/// IDR coded slice NAL unit type.
pub const NAL_IDR: u8 = 5;
/// Supplemental enhancement information NAL unit type.
pub const NAL_SEI: u8 = 6;
/// Sequence parameter set NAL unit type.
pub const NAL_SPS: u8 = 7;
/// Picture parameter set NAL unit type.
pub const NAL_PPS: u8 = 8;
/// Access unit delimiter NAL unit type.
pub const NAL_AUD: u8 = 9;

/// Give the low 5 bits of the first NAL byte, or `0` for an empty slice.
pub fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |byte| byte & 0x1f)
}

/// One assembled H.264 access unit in Annex-B byte form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    /// Extended RTP timestamp in 90 kHz clock ticks.
    pub timestamp: u64,
    /// Arrival instant of the last packet in this unit.
    pub arrival: Instant,
    /// Whether this unit holds at least one IDR slice.
    pub keyframe: bool,
    /// Whether this unit is the first unit after a dropped unit.
    pub after_loss: bool,
    /// NAL unit types of this unit, in stream order.
    pub nal_types: Vec<u8>,
    /// Annex-B bytes with a 4-byte start code before each NAL unit.
    pub data: Vec<u8>,
}

impl AccessUnit {
    /// Tell whether this unit holds an SPS NAL unit.
    pub fn has_sps(&self) -> bool {
        self.nal_types.contains(&NAL_SPS)
    }

    /// Tell whether this unit holds a PPS NAL unit.
    pub fn has_pps(&self) -> bool {
        self.nal_types.contains(&NAL_PPS)
    }

    /// Give an iterator over each raw NAL unit with its start code removed.
    pub fn nals(&self) -> impl Iterator<Item = &[u8]> {
        NalIter { data: &self.data }
    }
}

struct NalIter<'a> {
    data: &'a [u8],
}

impl<'a> Iterator for NalIter<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let start = find_start_code(self.data)?;
            let rest = &self.data[start + START_CODE.len()..];
            let (nal, next_data) = match find_start_code(rest) {
                Some(end) => (&rest[..end], &rest[end..]),
                None => (rest, &[][..]),
            };
            self.data = next_data;
            if !nal.is_empty() {
                return Some(nal);
            }
        }
    }
}

fn find_start_code(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(START_CODE.len())
        .position(|w| w == START_CODE)
}

/// Decoded header fields and frame size of an H.264 SPS NAL unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsInfo {
    /// The `profile_idc` byte from the SPS.
    pub profile_idc: u8,
    /// The constraint flag byte from the SPS.
    pub constraint_flags: u8,
    /// The `level_idc` byte from the SPS.
    pub level_idc: u8,
    /// Display width in pixels after the frame crop.
    pub width: u32,
    /// Display height in pixels after the frame crop.
    pub height: u32,
}

/// Decode profile, level, and cropped dimensions from an SPS NAL unit.
///
/// The input slice starts with the NAL header byte. This function removes
/// emulation prevention bytes (`00 00 03`) and reads the exp-Golomb fields.
/// High profiles (100, 110, 122, 244, 44, 83, 86, 118, and 128) require
/// `chroma_format_idc` equal to `1` and `seq_scaling_matrix_present_flag`
/// equal to `0`. Any unsupported value or read past the end gives `None`.
pub fn parse_sps(nal: &[u8]) -> Option<SpsInfo> {
    if nal_type(nal) != NAL_SPS {
        return None;
    }

    let rbsp = remove_emulation_prevention(&nal[1..]);
    let mut bits = BitReader::new(&rbsp);

    let profile_idc = bits.read_bits(8)? as u8;
    let constraint_flags = bits.read_bits(8)? as u8;
    let level_idc = bits.read_bits(8)? as u8;
    let _sps_id = bits.read_ue()?;

    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128
    ) {
        let chroma_format_idc = bits.read_ue()?;
        if chroma_format_idc != 1 {
            return None;
        }
        let _bit_depth_luma_minus8 = bits.read_ue()?;
        let _bit_depth_chroma_minus8 = bits.read_ue()?;
        let _qpprime_y_zero_transform_bypass_flag = bits.read_bit()?;
        let seq_scaling_matrix_present_flag = bits.read_bit()?;
        if seq_scaling_matrix_present_flag != 0 {
            return None;
        }
    }

    let _log2_max_frame_num_minus4 = bits.read_ue()?;
    let pic_order_cnt_type = bits.read_ue()?;
    match pic_order_cnt_type {
        0 => {
            let _log2_max_pic_order_cnt_lsb_minus4 = bits.read_ue()?;
        }
        1 => {
            let _delta_pic_order_always_zero_flag = bits.read_bit()?;
            let _offset_for_non_ref_pic = bits.read_se()?;
            let _offset_for_top_to_bottom_field = bits.read_se()?;
            let num_ref_frames = bits.read_ue()?;
            if num_ref_frames > 255 {
                return None;
            }
            for _ in 0..num_ref_frames {
                let _offset_for_ref_frame = bits.read_se()?;
            }
        }
        2 => {}
        _ => return None,
    }

    let _max_num_ref_frames = bits.read_ue()?;
    let _gaps_in_frame_num_value_allowed_flag = bits.read_bit()?;
    let pic_width_in_mbs_minus1 = bits.read_ue()?;
    let pic_height_in_map_units_minus1 = bits.read_ue()?;
    let frame_mbs_only_flag = u32::from(bits.read_bit()?);
    if frame_mbs_only_flag == 0 {
        let _mb_adaptive_frame_field_flag = bits.read_bit()?;
    }
    let _direct_8x8_inference_flag = bits.read_bit()?;
    let frame_cropping_flag = bits.read_bit()?;

    let (crop_left, crop_right, crop_top, crop_bottom) = if frame_cropping_flag == 1 {
        (
            bits.read_ue()?,
            bits.read_ue()?,
            bits.read_ue()?,
            bits.read_ue()?,
        )
    } else {
        (0, 0, 0, 0)
    };

    let coded_width = pic_width_in_mbs_minus1.checked_add(1)?.checked_mul(16)?;
    let crop_x = crop_left.checked_add(crop_right)?.checked_mul(2)?;
    let width = coded_width.checked_sub(crop_x)?;

    let frame_factor = 2u32 - frame_mbs_only_flag;
    let coded_height = frame_factor
        .checked_mul(pic_height_in_map_units_minus1.checked_add(1)?)?
        .checked_mul(16)?;
    let crop_y = frame_factor
        .checked_mul(2)?
        .checked_mul(crop_top.checked_add(crop_bottom)?)?;
    let height = coded_height.checked_sub(crop_y)?;

    if width == 0 || height == 0 {
        return None;
    }

    Some(SpsInfo {
        profile_idc,
        constraint_flags,
        level_idc,
        width,
        height,
    })
}

fn remove_emulation_prevention(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut zeros = 0usize;
    for &byte in body {
        if zeros >= 2 && byte == 0x03 {
            zeros = 0;
            continue;
        }
        if byte == 0x00 {
            zeros += 1;
        } else {
            zeros = 0;
        }
        out.push(byte);
    }
    out
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bit(&mut self) -> Option<u8> {
        let byte_idx = self.bit_pos / 8;
        let byte = *self.data.get(byte_idx)?;
        let shift = 7 - (self.bit_pos % 8);
        self.bit_pos += 1;
        Some((byte >> shift) & 1)
    }

    fn read_bits(&mut self, count: u8) -> Option<u32> {
        if count > 32 {
            return None;
        }
        let mut value = 0u32;
        for _ in 0..count {
            value = (value << 1) | u32::from(self.read_bit()?);
        }
        Some(value)
    }

    fn read_ue(&mut self) -> Option<u32> {
        let mut zeros = 0u8;
        while self.read_bit()? == 0 {
            zeros += 1;
            if zeros >= 32 {
                return None;
            }
        }
        if zeros == 0 {
            return Some(0);
        }
        let suffix = self.read_bits(zeros)?;
        let prefix = 1u32.checked_shl(u32::from(zeros))?;
        prefix.checked_sub(1)?.checked_add(suffix)
    }

    fn read_se(&mut self) -> Option<i32> {
        let code = self.read_ue()?;
        let half = code.div_ceil(2);
        if code % 2 == 1 {
            i32::try_from(half).ok()
        } else {
            i32::try_from(half).ok().and_then(i32::checked_neg)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let zeros = bit_len - 1;
            for _ in 0..zeros {
                self.write_bit(0);
            }
            self.write_bits(code, bit_len);
        }

        fn write_se(&mut self, value: i32) {
            let code = if value <= 0 {
                (value.unsigned_abs()) * 2
            } else {
                (value as u32) * 2 - 1
            };
            self.write_ue(code);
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
        let mut out = Vec::with_capacity(rbsp.len());
        let mut zeros = 0usize;
        for &byte in rbsp {
            if zeros == 2 && byte <= 0x03 {
                out.push(0x03);
                zeros = 0;
            }
            out.push(byte);
            if byte == 0x00 {
                zeros += 1;
            } else {
                zeros = 0;
            }
        }
        out
    }

    fn build_sps_nal(rbsp: &[u8]) -> Vec<u8> {
        let mut nal = vec![0x67];
        nal.extend_from_slice(&add_emulation_prevention(rbsp));
        nal
    }

    fn build_baseline_1080p_sps() -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_bits(66, 8); // profile_idc
        w.write_bits(0xc0, 8); // constraint_flags
        w.write_bits(40, 8); // level_idc
        w.write_ue(0); // seq_parameter_set_id
        w.write_ue(0); // log2_max_frame_num_minus4
        w.write_ue(0); // pic_order_cnt_type
        w.write_ue(0); // log2_max_pic_order_cnt_lsb_minus4
        w.write_ue(1); // max_num_ref_frames
        w.write_bit(0); // gaps_in_frame_num_value_allowed_flag
        w.write_ue(119); // pic_width_in_mbs_minus1 -> 1920
        w.write_ue(67); // pic_height_in_map_units_minus1 -> 1088
        w.write_bit(1); // frame_mbs_only_flag
        w.write_bit(1); // direct_8x8_inference_flag
        w.write_bit(1); // frame_cropping_flag
        w.write_ue(0); // crop_left
        w.write_ue(0); // crop_right
        w.write_ue(0); // crop_top
        w.write_ue(4); // crop_bottom -> 1088 - 8 = 1080
        build_sps_nal(&w.finish_rbsp())
    }

    #[test]
    fn nal_type_reads_low_five_bits() {
        assert_eq!(nal_type(&[]), 0);
        assert_eq!(nal_type(&[0x41]), NAL_SLICE);
        assert_eq!(nal_type(&[0x65]), NAL_IDR);
        assert_eq!(nal_type(&[0x06]), NAL_SEI);
        assert_eq!(nal_type(&[0x67]), NAL_SPS);
        assert_eq!(nal_type(&[0x68]), NAL_PPS);
        assert_eq!(nal_type(&[0x09]), NAL_AUD);
        assert_eq!(nal_type(&[0xe0]), 0);
    }

    #[test]
    fn parse_sps_baseline_1080p_with_crop() {
        let sps = build_baseline_1080p_sps();
        let info = parse_sps(&sps).expect("valid 1080p SPS");
        assert_eq!(
            info,
            SpsInfo {
                profile_idc: 66,
                constraint_flags: 0xc0,
                level_idc: 40,
                width: 1920,
                height: 1080,
            }
        );
    }

    #[test]
    fn parse_sps_high_profile_720p() {
        let mut w = BitWriter::new();
        w.write_bits(100, 8);
        w.write_bits(0x00, 8);
        w.write_bits(31, 8);
        w.write_ue(0);
        w.write_ue(1); // chroma_format_idc
        w.write_ue(0); // bit_depth_luma_minus8
        w.write_ue(0); // bit_depth_chroma_minus8
        w.write_bit(0); // qpprime_y_zero_transform_bypass_flag
        w.write_bit(0); // seq_scaling_matrix_present_flag
        w.write_ue(0); // log2_max_frame_num_minus4
        w.write_ue(2); // pic_order_cnt_type
        w.write_ue(2); // max_num_ref_frames
        w.write_bit(0);
        w.write_ue(79); // 1280
        w.write_ue(44); // 720
        w.write_bit(1); // frame_mbs_only_flag
        w.write_bit(1);
        w.write_bit(0); // frame_cropping_flag
        let sps = build_sps_nal(&w.finish_rbsp());

        let info = parse_sps(&sps).expect("valid 720p high profile SPS");
        assert_eq!(
            info,
            SpsInfo {
                profile_idc: 100,
                constraint_flags: 0x00,
                level_idc: 31,
                width: 1280,
                height: 720,
            }
        );
    }

    #[test]
    fn parse_sps_emulation_prevention_and_poc_type_one() {
        let mut w = BitWriter::new();
        w.write_bits(77, 8);
        w.write_bits(0x00, 8);
        w.write_bits(30, 8);
        w.write_ue(0);
        w.write_ue(4);
        w.write_ue(1); // pic_order_cnt_type = 1
        w.write_bit(0); // delta_pic_order_always_zero_flag
        w.write_se(1_000_000); // long zero run creates a 00 00 03 escape
        w.write_se(20); // offset_for_top_to_bottom_field
        w.write_ue(2); // num_ref_frames_in_pic_order_cnt_cycle
        w.write_se(0);
        w.write_se(-1);
        w.write_ue(1);
        w.write_bit(0);
        w.write_ue(19); // 320
        w.write_ue(7); // (2 - 0) * 8 * 16 = 256
        w.write_bit(0); // frame_mbs_only_flag = 0
        w.write_bit(1); // mb_adaptive_frame_field_flag
        w.write_bit(1);
        w.write_bit(1); // crop
        w.write_ue(4); // left 8
        w.write_ue(4); // right 8 -> width 304
        w.write_ue(2); // top 8
        w.write_ue(2); // bottom 8 -> height 240
        let rbsp = w.finish_rbsp();
        let sps = build_sps_nal(&rbsp);
        assert!(sps.windows(3).any(|win| win == [0x00, 0x00, 0x03]));

        let info = parse_sps(&sps).expect("valid SPS with emulation prevention");
        assert_eq!(info.profile_idc, 77);
        assert_eq!(info.width, 304);
        assert_eq!(info.height, 240);
    }

    #[test]
    fn parse_sps_rejects_short_and_unsupported() {
        let sps = build_baseline_1080p_sps();
        for len in 0..sps.len() - 1 {
            assert_eq!(parse_sps(&sps[..len]), None, "length {len} must fail");
        }
        assert_eq!(parse_sps(&[]), None);
        assert_eq!(parse_sps(&[0x65, 66, 0xc0, 40]), None);

        let mut bad_chroma = BitWriter::new();
        bad_chroma.write_bits(100, 8);
        bad_chroma.write_bits(0, 8);
        bad_chroma.write_bits(31, 8);
        bad_chroma.write_ue(0);
        bad_chroma.write_ue(2); // 4:2:2 not supported
        assert_eq!(parse_sps(&build_sps_nal(&bad_chroma.finish_rbsp())), None);

        let mut bad_scaling = BitWriter::new();
        bad_scaling.write_bits(100, 8);
        bad_scaling.write_bits(0, 8);
        bad_scaling.write_bits(31, 8);
        bad_scaling.write_ue(0);
        bad_scaling.write_ue(1);
        bad_scaling.write_ue(0);
        bad_scaling.write_ue(0);
        bad_scaling.write_bit(0);
        bad_scaling.write_bit(1); // scaling matrix not supported
        assert_eq!(parse_sps(&build_sps_nal(&bad_scaling.finish_rbsp())), None);
    }

    #[test]
    fn access_unit_helpers_check_sets_and_split_nals() {
        let now = Instant::now();
        let data = vec![
            0, 0, 0, 1, 0x09, 0x10, // AUD
            0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x28, // SPS
            0, 0, 0, 1, 0x68, 0xce, // PPS
            0, 0, 0, 1, 0x65, 0x88, // IDR
        ];
        let unit = AccessUnit {
            timestamp: 90_000,
            arrival: now,
            keyframe: true,
            after_loss: false,
            nal_types: vec![NAL_AUD, NAL_SPS, NAL_PPS, NAL_IDR],
            data,
        };
        assert!(unit.has_sps());
        assert!(unit.has_pps());
        let nals: Vec<&[u8]> = unit.nals().collect();
        assert_eq!(
            nals,
            vec![
                &[0x09, 0x10][..],
                &[0x67, 0x42, 0xc0, 0x28][..],
                &[0x68, 0xce][..],
                &[0x65, 0x88][..],
            ]
        );

        let empty = AccessUnit {
            timestamp: 0,
            arrival: now,
            keyframe: false,
            after_loss: false,
            nal_types: Vec::new(),
            data: Vec::new(),
        };
        assert!(!empty.has_sps());
        assert!(!empty.has_pps());
        assert_eq!(empty.nals().count(), 0);
    }

    #[test]
    fn parse_sps_of_live_clip_gives_1920_by_1080() {
        let (_header, records) =
            crate::clip::read_clip(&rv_testkit::media_clip_path()).expect("read live clip");
        let (units, _audio, _stats) =
            crate::clip::assemble_clip(&records, crate::assembler::AssemblerConfig::default());
        let sps = units
            .iter()
            .flat_map(AccessUnit::nals)
            .find(|nal| nal_type(nal) == NAL_SPS)
            .expect("SPS in live clip");
        let info = parse_sps(sps).expect("valid SPS");
        assert_eq!(info.width, 1920);
        assert_eq!(info.height, 1080);
    }
}
