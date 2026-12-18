//! RFC 6184 H.264 RTP packetizer for one access unit.

const NAL_STAP_A: u8 = 24;
const NAL_FU_A: u8 = 28;
const FU_START: u8 = 0x80;
const FU_END: u8 = 0x40;

fn is_slice(nal: &[u8]) -> bool {
    matches!(nal[0] & 0x1f, 1..=5)
}

fn flush_stap_a(batch: &mut Vec<&[u8]>, out: &mut Vec<Vec<u8>>) {
    if batch.is_empty() {
        return;
    }
    if batch.len() == 1 {
        out.push(batch.remove(0).to_vec());
        return;
    }

    let mut max_f: u8 = 0;
    let mut max_nri: u8 = 0;
    let mut total_len: usize = 1;
    for nal in batch.iter() {
        max_f = max_f.max(nal[0] & 0x80);
        max_nri = max_nri.max(nal[0] & 0x60);
        total_len += 2 + nal.len();
    }

    let mut payload = Vec::with_capacity(total_len);
    payload.push(max_f | max_nri | NAL_STAP_A);
    for nal in batch.drain(..) {
        let len = u16::try_from(nal.len()).expect("STAP-A NAL length fits in u16");
        payload.extend_from_slice(&len.to_be_bytes());
        payload.extend_from_slice(nal);
    }
    out.push(payload);
}

fn push_fu_a(nal: &[u8], mtu: usize, out: &mut Vec<Vec<u8>>) {
    assert!(mtu >= 3, "MTU must be at least 3 bytes for FU-A");
    let max_frag = mtu - 2;
    let f_nri = nal[0] & 0xe0;
    let nal_type = nal[0] & 0x1f;
    let fu_indicator = f_nri | NAL_FU_A;
    let body = &nal[1..];
    let count = body.len().div_ceil(max_frag);

    for (index, chunk) in body.chunks(max_frag).enumerate() {
        let start = if index == 0 { FU_START } else { 0 };
        let end = if index + 1 == count { FU_END } else { 0 };
        let mut payload = Vec::with_capacity(2 + chunk.len());
        payload.push(fu_indicator);
        payload.push(start | end | nal_type);
        payload.extend_from_slice(chunk);
        out.push(payload);
    }
}

/// Convert the NAL units of one H.264 access unit into `(marker, payload)` RTP packets.
///
/// The function puts small non-slice NAL units at the start into one STAP-A packet (type 24).
/// Each subsequent NAL unit up to `mtu` bytes becomes one single NAL packet.
/// A larger NAL unit splits into FU-A packets (type 28).
/// Only the last packet has `marker` set to `true`.
pub fn packetize_h264(nals: &[Vec<u8>], mtu: usize) -> Vec<(bool, Vec<u8>)> {
    let mut payloads: Vec<Vec<u8>> = Vec::new();
    let mut stap_batch: Vec<&[u8]> = Vec::new();
    let mut stap_size: usize = 0;
    let mut index: usize = 0;

    while index < nals.len() {
        let nal = &nals[index];
        if nal.is_empty() {
            index += 1;
            continue;
        }
        if is_slice(nal) || nal.len() > mtu {
            break;
        }

        let entry_size = 2 + nal.len();
        let can_fit_in_stap = u16::try_from(nal.len()).is_ok() && entry_size < mtu;
        if !can_fit_in_stap {
            flush_stap_a(&mut stap_batch, &mut payloads);
            stap_size = 0;
            payloads.push(nal.clone());
            index += 1;
            continue;
        }

        let next_size = if stap_batch.is_empty() {
            1 + entry_size
        } else {
            stap_size + entry_size
        };
        if next_size > mtu {
            flush_stap_a(&mut stap_batch, &mut payloads);
            stap_batch.push(nal);
            stap_size = 1 + entry_size;
        } else {
            stap_batch.push(nal);
            stap_size = next_size;
        }
        index += 1;
    }

    flush_stap_a(&mut stap_batch, &mut payloads);

    for nal in &nals[index..] {
        if nal.is_empty() {
            continue;
        }
        if nal.len() <= mtu {
            payloads.push(nal.clone());
        } else {
            push_fu_a(nal, mtu, &mut payloads);
        }
    }

    let total = payloads.len();
    payloads
        .into_iter()
        .enumerate()
        .map(|(i, payload)| (i + 1 == total, payload))
        .collect()
}
