//! Annex-B H.264 NAL unit and access unit helpers.

const START_CODE_3: [u8; 3] = [0, 0, 1];

/// Non-IDR coded slice NAL unit type.
pub const NAL_SLICE: u8 = 1;
/// IDR coded slice NAL unit type.
pub const NAL_IDR: u8 = 5;
/// Sequence parameter set NAL unit type.
pub const NAL_SPS: u8 = 7;
/// Picture parameter set NAL unit type.
pub const NAL_PPS: u8 = 8;
/// Access unit delimiter NAL unit type.
pub const NAL_AUD: u8 = 9;

/// Return the low 5 bits of the first NAL byte, or `0` for an empty slice.
#[must_use]
pub fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |byte| byte & 0x1f)
}

/// Iterator over the NAL units in an Annex-B byte slice, with no start codes.
#[derive(Debug, Clone)]
pub struct NalUnits<'a> {
    data: &'a [u8],
}

impl<'a> Iterator for NalUnits<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let start = find_start_code(self.data)?;
            let rest = &self.data[start + START_CODE_3.len()..];
            let (raw, next_data) = match find_start_code(rest) {
                Some(end) => (&rest[..end], &rest[end..]),
                None => (rest, &[][..]),
            };
            self.data = next_data;
            let nal = trim_final_zeros(raw);
            if !nal.is_empty() {
                return Some(nal);
            }
        }
    }
}

/// Return an iterator over the NAL units in an Annex-B byte slice, with no start codes.
///
/// Accept 3-byte (`00 00 01`) and 4-byte (`00 00 00 01`) start codes.
/// Remove zero bytes at the end of each NAL unit.
/// Data with no start code gives no NAL unit.
#[must_use]
pub fn nal_units(data: &[u8]) -> NalUnits<'_> {
    NalUnits { data }
}

/// Return `true` when an IDR slice NAL unit is in `data`.
#[must_use]
pub fn is_keyframe(data: &[u8]) -> bool {
    nal_units(data).any(|nal| nal_type(nal) == NAL_IDR)
}

/// Return the last SPS and the last PPS in `data`, if both exist.
#[must_use]
pub fn parameter_sets(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut sps = None;
    let mut pps = None;
    for nal in nal_units(data) {
        match nal_type(nal) {
            NAL_SPS => sps = Some(nal),
            NAL_PPS => pps = Some(nal),
            _ => {}
        }
    }
    Some((sps?, pps?))
}

/// Convert Annex-B bytes into AVCC form with a 4-byte big-endian length before each NAL unit.
///
/// When `skip_parameter_sets` is `true`, omit SPS, PPS, and AUD NAL units.
#[must_use]
pub fn to_avcc(data: &[u8], skip_parameter_sets: bool) -> Vec<u8> {
    let included = nal_units(data).filter(|nal| {
        !(skip_parameter_sets && matches!(nal_type(nal), NAL_SPS | NAL_PPS | NAL_AUD))
    });
    let mut total = 0usize;
    for nal in included.clone() {
        if u32::try_from(nal.len()).is_ok() {
            total = total.saturating_add(4).saturating_add(nal.len());
        }
    }

    let mut out = Vec::with_capacity(total);
    for nal in included {
        let Ok(len) = u32::try_from(nal.len()) else {
            continue;
        };
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

/// Split an Annex-B byte stream into access units at each AUD NAL unit.
///
/// The bytes before the first AUD form one unit if they hold a NAL unit.
/// Each output slice keeps its start codes.
#[derive(Debug, Clone)]
pub struct AccessUnitSplitter<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> AccessUnitSplitter<'a> {
    /// Make a splitter for `stream`.
    #[must_use]
    pub fn new(stream: &'a [u8]) -> Self {
        Self {
            data: stream,
            position: 0,
        }
    }
}

impl<'a> Iterator for AccessUnitSplitter<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        while self.position < self.data.len() {
            let start = self.position;
            let mut next_sc3 = find_start_code(&self.data[start..]).map(|offset| start + offset);
            let mut unit_end = self.data.len();
            let mut saw_nal = false;

            while let Some(sc3) = next_sc3 {
                let sc_start = if sc3 > start && self.data[sc3 - 1] == 0 {
                    sc3 - 1
                } else {
                    sc3
                };
                let nal_start = sc3 + START_CODE_3.len();
                let after = find_start_code(&self.data[nal_start..]).map(|o| nal_start + o);
                let nal_end = after.unwrap_or(self.data.len());
                let nal = trim_final_zeros(&self.data[nal_start..nal_end]);

                if !nal.is_empty() {
                    if nal_type(nal) == NAL_AUD && sc_start > start {
                        unit_end = sc_start;
                        break;
                    }
                    saw_nal = true;
                }
                next_sc3 = after;
            }

            self.position = unit_end;
            if saw_nal {
                return Some(&self.data[start..unit_end]);
            }
        }
        None
    }
}

fn find_start_code(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(START_CODE_3.len())
        .position(|window| window == START_CODE_3)
}

fn trim_final_zeros(mut bytes: &[u8]) -> &[u8] {
    while let Some((&0, rest)) = bytes.split_last() {
        bytes = rest;
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nal_units_reads_three_and_four_byte_start_codes_and_trims_zeros() {
        let data = [
            0, 0, 1, 0x67, 0x42, 0x00, // 3-byte start code, one extra zero before 4-byte code
            0, 0, 0, 1, 0x68, 0xce, 0x00, 0x00, // 4-byte start code, two extra zeros
            0, 0, 1, 0x65, 0x88, // 3-byte start code
        ];
        let nals: Vec<&[u8]> = nal_units(&data).collect();
        assert_eq!(nals, vec![&[0x67, 0x42][..], &[0x68, 0xce], &[0x65, 0x88]]);
    }

    #[test]
    fn nal_units_gives_empty_for_no_start_code_or_empty_nals() {
        assert_eq!(nal_units(&[]).count(), 0);
        assert_eq!(nal_units(&[0x67, 0x42, 0xc0]).count(), 0);
        assert_eq!(nal_units(&[0, 0, 1, 0, 0, 0, 1, 0, 0]).count(), 0);
    }

    #[test]
    fn nal_type_reads_low_five_bits() {
        assert_eq!(nal_type(&[]), 0);
        assert_eq!(nal_type(&[0x41]), NAL_SLICE);
        assert_eq!(nal_type(&[0x65]), NAL_IDR);
        assert_eq!(nal_type(&[0x67]), NAL_SPS);
        assert_eq!(nal_type(&[0x68]), NAL_PPS);
        assert_eq!(nal_type(&[0x09]), NAL_AUD);
    }

    #[test]
    fn is_keyframe_detects_idr() {
        assert!(!is_keyframe(&[]));
        assert!(!is_keyframe(&[0, 0, 0, 1, 0x41, 0x9a]));
        assert!(is_keyframe(&[0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x65, 0x88]));
    }

    #[test]
    fn parameter_sets_returns_last_sps_and_last_pps() {
        let data = [
            0, 0, 0, 1, 0x67, 0x01, // first SPS
            0, 0, 0, 1, 0x68, 0x11, // first PPS
            0, 0, 1, 0x67, 0x02, // second SPS
            0, 0, 1, 0x68, 0x22, // second PPS
            0, 0, 1, 0x65, 0x88,
        ];
        assert_eq!(
            parameter_sets(&data),
            Some((&[0x67, 0x02][..], &[0x68, 0x22][..]))
        );
        assert_eq!(parameter_sets(&[0, 0, 1, 0x67, 0x01]), None);
        assert_eq!(parameter_sets(&[0, 0, 1, 0x68, 0x11]), None);
    }

    #[test]
    fn to_avcc_with_and_without_parameter_sets() {
        let data = [
            0, 0, 0, 1, 0x09, 0xf0, // AUD
            0, 0, 0, 1, 0x67, 0x42, 0xc0, // SPS
            0, 0, 1, 0x68, 0xce, // PPS
            0, 0, 1, 0x65, 0x88, // IDR
        ];
        assert_eq!(
            to_avcc(&data, false),
            vec![
                0, 0, 0, 2, 0x09, 0xf0, // AUD
                0, 0, 0, 3, 0x67, 0x42, 0xc0, // SPS
                0, 0, 0, 2, 0x68, 0xce, // PPS
                0, 0, 0, 2, 0x65, 0x88, // IDR
            ]
        );
        assert_eq!(to_avcc(&data, true), vec![0, 0, 0, 2, 0x65, 0x88]);
        assert!(to_avcc(&[0xaa, 0xbb], false).is_empty());
    }

    #[test]
    fn splitter_handles_prefix_and_two_units() {
        let prefix = [0, 0, 1, 0x65, 0x88];
        let unit1 = [0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1, 0x41, 0x01];
        let unit2 = [0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x41, 0x02];
        let mut stream = Vec::new();
        stream.extend_from_slice(&prefix);
        stream.extend_from_slice(&unit1);
        stream.extend_from_slice(&unit2);

        let units: Vec<&[u8]> = AccessUnitSplitter::new(&stream).collect();
        assert_eq!(units, vec![&prefix[..], &unit1[..], &unit2[..]]);
    }

    #[test]
    fn splitter_drops_prefix_with_no_nal() {
        let mut stream = vec![0xaa, 0xbb];
        let unit = [0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x65];
        stream.extend_from_slice(&unit);

        let units: Vec<&[u8]> = AccessUnitSplitter::new(&stream).collect();
        assert_eq!(units, vec![&unit[..]]);
        assert_eq!(AccessUnitSplitter::new(&[]).count(), 0);
        assert_eq!(AccessUnitSplitter::new(&[0xaa, 0xbb]).count(), 0);
    }
}
