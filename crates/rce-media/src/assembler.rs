//! RFC 6184 H.264 RTP depacketizer, reorder buffer, and access unit assembler.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::time::{Duration, Instant};

use crate::h264::{AccessUnit, NAL_AUD, NAL_IDR, NAL_SPS, START_CODE, nal_type};

const NAL_STAP_A: u8 = 24;
const NAL_FU_A: u8 = 28;
const DEFAULT_MAX_HOLD: Duration = Duration::from_millis(250);
const DEFAULT_MAX_PACKETS: usize = 2048;

/// Limits for the reorder buffer and gap hold of [`H264Assembler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssemblerConfig {
    /// Maximum time to hold output for an absent sequence number.
    pub max_hold: Duration,
    /// Maximum number of buffered packets before a forced drop.
    pub max_packets: usize,
}

impl Default for AssemblerConfig {
    fn default() -> Self {
        Self {
            max_hold: DEFAULT_MAX_HOLD,
            max_packets: DEFAULT_MAX_PACKETS,
        }
    }
}

/// One received RTP video packet passed to [`H264Assembler::push`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtpIn<'a> {
    /// Extended RTP sequence number.
    pub seq: u64,
    /// Extended RTP timestamp in 90 kHz clock ticks.
    pub timestamp: u64,
    /// RTP marker bit that marks the end of an access unit.
    pub marker: bool,
    /// RTP payload bytes with no RTP header, extension, or pad bytes.
    pub payload: &'a [u8],
    /// Arrival instant of the packet.
    pub arrival: Instant,
}

/// Counters collected by [`H264Assembler`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AssemblerStats {
    /// Total RTP packets passed to `push`.
    pub packets: u64,
    /// Total complete access units emitted.
    pub units: u64,
    /// Total emitted access units that hold an IDR slice.
    pub keyframes: u64,
    /// Total damaged access units dropped after a gap or bad payload.
    pub dropped_units: u64,
    /// Total absent sequence numbers skipped when a hold ended.
    pub lost_packets: u64,
    /// Total packets dropped with a sequence number below `next_seq`.
    pub late_packets: u64,
    /// Total duplicate packets dropped while the same sequence number stayed buffered.
    pub duplicate_packets: u64,
    /// Total units rejected because the RTP payload failed RFC 6184 checks.
    pub bad_packets: u64,
    /// Total packets that filled a gap after a later sequence number arrived.
    pub recovered_packets: u64,
}

#[derive(Debug, Clone)]
struct Packet {
    timestamp: u64,
    marker: bool,
    payload: Vec<u8>,
    arrival: Instant,
}

/// Reorders H.264 RTP packets and builds Annex-B [`AccessUnit`] values.
///
/// Startup rule: before the first expected sequence number is set, the
/// assembler buffers packets up to `max_packets`. It waits for a packet that
/// starts a unit for sure. A single NAL unit or a STAP-A packet starts a unit
/// for sure when its first NAL unit is an AUD (type 9) or an SPS (type 7).
/// A FU-A start packet starts a unit for sure when its NAL type is an IDR
/// (type 5) or an SPS (type 7). Once that packet arrives, the assembler sets
/// the next expected sequence number to it and discards earlier buffered
/// packets.
///
/// The assembler waits for a keyframe at the start of a stream and after each
/// dropped unit. Intact non-keyframe units discarded while it waits do not
/// increase `dropped_units`.
#[derive(Debug, Clone)]
pub struct H264Assembler {
    config: AssemblerConfig,
    packets: BTreeMap<u64, Packet>,
    next_seq: Option<u64>,
    max_seen_seq: Option<u64>,
    hold_deadline: Option<Instant>,
    wait_keyframe: bool,
    after_loss: bool,
    stats: AssemblerStats,
}

impl Default for H264Assembler {
    fn default() -> Self {
        Self::new(AssemblerConfig::default())
    }
}

impl H264Assembler {
    /// Make a new assembler with the given configuration.
    pub fn new(config: AssemblerConfig) -> Self {
        Self {
            config,
            packets: BTreeMap::new(),
            next_seq: None,
            max_seen_seq: None,
            hold_deadline: None,
            wait_keyframe: true,
            after_loss: false,
            stats: AssemblerStats::default(),
        }
    }

    /// Insert one RTP packet and give each access unit that is now complete.
    pub fn push(&mut self, packet: RtpIn<'_>) -> Vec<AccessUnit> {
        self.stats.packets += 1;

        match self.next_seq {
            None => self.push_startup(packet),
            Some(next) => {
                if packet.seq < next {
                    self.stats.late_packets += 1;
                    return Vec::new();
                }
                if self.packets.contains_key(&packet.seq) {
                    self.stats.duplicate_packets += 1;
                    return Vec::new();
                }
                if self.max_seen_seq.is_some_and(|max| packet.seq < max) {
                    self.stats.recovered_packets += 1;
                }
                self.record_seen(packet.seq);
                self.insert_packet(packet);
            }
        }

        let mut out = Vec::new();
        self.drain(None, &mut out);
        out
    }

    /// Give the deadline of the active gap hold, or `None` when no hold is active.
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.hold_deadline
    }

    /// Expire an active gap hold whose deadline is at or before `now`.
    ///
    /// Give each access unit that becomes complete after the skip.
    pub fn handle_timeout(&mut self, now: Instant) -> Vec<AccessUnit> {
        if self.hold_deadline.is_none_or(|deadline| now < deadline) {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.drain(Some(now), &mut out);
        out
    }

    /// Give a snapshot of the assembler counters.
    pub fn stats(&self) -> AssemblerStats {
        self.stats
    }

    fn push_startup(&mut self, packet: RtpIn<'_>) {
        if self.packets.contains_key(&packet.seq) {
            self.stats.duplicate_packets += 1;
            return;
        }
        self.record_seen(packet.seq);
        self.insert_packet(packet);

        if is_sure_unit_start(packet.payload) {
            self.next_seq = Some(packet.seq);
            self.packets.retain(|&seq, _| seq >= packet.seq);
            return;
        }

        while self.packets.len() > self.config.max_packets {
            self.packets.pop_first();
        }
    }

    fn record_seen(&mut self, seq: u64) {
        self.max_seen_seq = Some(self.max_seen_seq.map_or(seq, |max| max.max(seq)));
    }

    fn insert_packet(&mut self, packet: RtpIn<'_>) {
        self.packets.insert(
            packet.seq,
            Packet {
                timestamp: packet.timestamp,
                marker: packet.marker,
                payload: packet.payload.to_vec(),
                arrival: packet.arrival,
            },
        );
    }

    fn drain(&mut self, now: Option<Instant>, out: &mut Vec<AccessUnit>) {
        let Some(mut next) = self.next_seq else {
            self.hold_deadline = None;
            return;
        };

        loop {
            if let Some(first) = self.packets.get(&next) {
                let unit_ts = first.timestamp;
                let mut cursor = next;
                let mut ended = false;
                let mut complete_end = None;

                while let Some(pkt) = self.packets.get(&cursor) {
                    if pkt.timestamp != unit_ts {
                        complete_end = Some(cursor);
                        ended = true;
                        break;
                    }
                    cursor += 1;
                    if pkt.marker {
                        complete_end = Some(cursor);
                        ended = true;
                        break;
                    }
                }

                if ended {
                    let end = complete_end.expect("ended unit has an end sequence");
                    self.emit_range(next, end, unit_ts, out);
                    next = end;
                    self.next_seq = Some(next);
                    continue;
                }

                let has_after = self
                    .packets
                    .range((Bound::Excluded(cursor), Bound::Unbounded))
                    .next()
                    .is_some();

                if !has_after {
                    if self.config.max_packets > 0 && self.packets.len() >= self.config.max_packets
                    {
                        self.remove_range(next, cursor);
                        self.mark_drop();
                        next = cursor;
                        self.next_seq = Some(next);
                    }
                    self.hold_deadline = None;
                    break;
                }

                if let Some(new_next) = self.resolve_gap(next, cursor, Some(unit_ts), now) {
                    next = new_next;
                    self.next_seq = Some(next);
                    continue;
                }
                break;
            }

            if self.packets.is_empty() {
                self.hold_deadline = None;
                break;
            }

            if let Some(new_next) = self.resolve_gap(next, next, None, now) {
                next = new_next;
                self.next_seq = Some(next);
                continue;
            }
            break;
        }
    }

    fn resolve_gap(
        &mut self,
        unit_start: u64,
        gap_seq: u64,
        started_ts: Option<u64>,
        now: Option<Instant>,
    ) -> Option<u64> {
        let mut after = self
            .packets
            .range((Bound::Excluded(gap_seq), Bound::Unbounded));
        let (&first_after_seq, first_after_pkt) = after.next()?;
        let mut earliest_arrival = first_after_pkt.arrival;
        for (_, pkt) in after {
            if pkt.arrival < earliest_arrival {
                earliest_arrival = pkt.arrival;
            }
        }

        let deadline = earliest_arrival + self.config.max_hold;
        let timed_out = now.is_some_and(|t| t >= deadline);
        let full = self.packets.len() >= self.config.max_packets;
        if !timed_out && !full {
            self.hold_deadline = Some(deadline);
            return None;
        }

        self.hold_deadline = None;
        self.remove_range(unit_start, gap_seq);
        self.stats.lost_packets += first_after_seq - gap_seq;
        self.mark_drop();

        let new_next = match started_ts {
            Some(unit_ts) => self.skip_unit(first_after_seq, unit_ts),
            None => {
                let first_pkt = &self.packets[&first_after_seq];
                if is_sure_unit_start(&first_pkt.payload) {
                    first_after_seq
                } else {
                    let damaged_ts = first_pkt.timestamp;
                    self.skip_unit(first_after_seq, damaged_ts)
                }
            }
        };
        Some(new_next)
    }

    fn skip_unit(&mut self, mut cursor: u64, damaged_ts: u64) -> u64 {
        while let Some((&seq, pkt)) = self.packets.first_key_value() {
            if pkt.timestamp != damaged_ts {
                break;
            }
            if seq > cursor {
                self.stats.lost_packets += seq - cursor;
            }
            let marker = pkt.marker;
            self.packets.pop_first();
            cursor = seq + 1;
            if marker {
                break;
            }
        }
        cursor
    }

    fn remove_range(&mut self, start: u64, end: u64) {
        for seq in start..end {
            self.packets.remove(&seq);
        }
    }

    fn mark_drop(&mut self) {
        self.stats.dropped_units += 1;
        self.wait_keyframe = true;
        self.after_loss = true;
    }

    fn emit_range(&mut self, start: u64, end: u64, timestamp: u64, out: &mut Vec<AccessUnit>) {
        let mut unit_packets = Vec::with_capacity((end - start) as usize);
        for seq in start..end {
            if let Some(pkt) = self.packets.remove(&seq) {
                unit_packets.push(pkt);
            }
        }
        let Some(last) = unit_packets.last() else {
            return;
        };
        let arrival = last.arrival;

        let Ok((data, nal_types, keyframe)) = depacketize(&unit_packets) else {
            self.stats.bad_packets += 1;
            self.mark_drop();
            return;
        };

        if self.wait_keyframe {
            if !keyframe {
                return;
            }
            self.wait_keyframe = false;
        }

        let after_loss = self.after_loss;
        self.after_loss = false;
        self.stats.units += 1;
        if keyframe {
            self.stats.keyframes += 1;
        }

        out.push(AccessUnit {
            timestamp,
            arrival,
            keyframe,
            after_loss,
            nal_types,
            data,
        });
    }
}

fn is_sure_unit_start(payload: &[u8]) -> bool {
    match nal_type(payload) {
        NAL_AUD | NAL_SPS => true,
        NAL_STAP_A => {
            if payload.len() < 4 {
                return false;
            }
            let size = u16::from_be_bytes([payload[1], payload[2]]) as usize;
            if size == 0 || 3 + size > payload.len() {
                return false;
            }
            matches!(nal_type(&payload[3..]), NAL_AUD | NAL_SPS)
        }
        NAL_FU_A => {
            if payload.len() < 2 {
                return false;
            }
            let fu_header = payload[1];
            let start = (fu_header & 0x80) != 0;
            let inner = fu_header & 0x1f;
            start && matches!(inner, NAL_SPS | NAL_IDR)
        }
        _ => false,
    }
}

fn depacketize(packets: &[Packet]) -> Result<(Vec<u8>, Vec<u8>, bool), ()> {
    let mut data = Vec::new();
    let mut nal_types = Vec::new();
    let mut keyframe = false;
    let mut fu_active = false;

    for pkt in packets {
        let payload = &pkt.payload;
        let &header = payload.first().ok_or(())?;
        let ntype = header & 0x1f;

        match ntype {
            1..=23 => {
                if fu_active {
                    return Err(());
                }
                data.extend_from_slice(&START_CODE);
                data.extend_from_slice(payload);
                nal_types.push(ntype);
                if ntype == NAL_IDR {
                    keyframe = true;
                }
            }
            NAL_STAP_A => {
                if fu_active || payload.len() <= 1 {
                    return Err(());
                }
                let mut offset = 1;
                while offset < payload.len() {
                    if offset + 2 > payload.len() {
                        return Err(());
                    }
                    let size = u16::from_be_bytes([payload[offset], payload[offset + 1]]) as usize;
                    offset += 2;
                    if size == 0 || offset + size > payload.len() {
                        return Err(());
                    }
                    let nal = &payload[offset..offset + size];
                    offset += size;
                    let inner_type = nal_type(nal);
                    if !(1..=23).contains(&inner_type) {
                        return Err(());
                    }
                    data.extend_from_slice(&START_CODE);
                    data.extend_from_slice(nal);
                    nal_types.push(inner_type);
                    if inner_type == NAL_IDR {
                        keyframe = true;
                    }
                }
            }
            NAL_FU_A => {
                if payload.len() < 2 {
                    return Err(());
                }
                let fu_header = payload[1];
                let start = (fu_header & 0x80) != 0;
                let end = (fu_header & 0x40) != 0;
                let inner_type = fu_header & 0x1f;
                let frag = &payload[2..];

                if start && end {
                    return Err(());
                }
                if start {
                    if fu_active || !(1..=23).contains(&inner_type) {
                        return Err(());
                    }
                    fu_active = true;
                    let nal_header = (header & 0xe0) | inner_type;
                    data.extend_from_slice(&START_CODE);
                    data.push(nal_header);
                    data.extend_from_slice(frag);
                    nal_types.push(inner_type);
                    if inner_type == NAL_IDR {
                        keyframe = true;
                    }
                } else {
                    if !fu_active {
                        return Err(());
                    }
                    data.extend_from_slice(frag);
                    if end {
                        fu_active = false;
                    }
                }
            }
            _ => return Err(()),
        }
    }

    if fu_active || nal_types.is_empty() {
        return Err(());
    }

    Ok((data, nal_types, keyframe))
}

/// Extends 16-bit RTP sequence numbers into a monotonic `u64` space.
///
/// The first value maps to `u64::from(value) + (1 << 16)` so that a value
/// just before it does not drop below zero. Each next value maps to the
/// nearest point to the last value across the 16-bit wrap in either direction.
#[derive(Debug, Clone, Default)]
pub struct SeqExtender {
    last: Option<u64>,
}

impl SeqExtender {
    /// Make a new extender with no last value.
    pub fn new() -> Self {
        Self::default()
    }

    /// Extend one 16-bit RTP sequence number.
    pub fn extend(&mut self, value: u16) -> u64 {
        let extended = match self.last {
            None => u64::from(value) + (1u64 << 16),
            Some(last) => {
                let delta = value.wrapping_sub(last as u16) as i16;
                last.wrapping_add_signed(i64::from(delta))
            }
        };
        self.last = Some(extended);
        extended
    }
}

/// Extends 32-bit RTP timestamps into a monotonic `u64` space.
///
/// The first value maps to `u64::from(value) + (1 << 32)` so that a value
/// just before it does not drop below zero. Each next value maps to the
/// nearest point to the last value across the 32-bit wrap in either direction.
#[derive(Debug, Clone, Default)]
pub struct TimestampExtender {
    last: Option<u64>,
}

impl TimestampExtender {
    /// Make a new extender with no last value.
    pub fn new() -> Self {
        Self::default()
    }

    /// Extend one 32-bit RTP timestamp.
    pub fn extend(&mut self, value: u32) -> u64 {
        let extended = match self.last {
            None => u64::from(value) + (1u64 << 32),
            Some(last) => {
                let delta = value.wrapping_sub(last as u32) as i32;
                last.wrapping_add_signed(i64::from(delta))
            }
        };
        self.last = Some(extended);
        extended
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::h264::{NAL_PPS, NAL_SLICE};

    struct TestRtp {
        seq: u64,
        timestamp: u64,
        marker: bool,
        payload: Vec<u8>,
    }

    fn make_nal(header: u8, body_len: usize, seed: u8) -> Vec<u8> {
        let mut nal = Vec::with_capacity(1 + body_len);
        nal.push(header);
        for i in 0..body_len {
            // Avoid 0x00 so synthetic bytes never mimic a start code.
            let b = (seed.wrapping_add(i as u8) % 250) + 1;
            nal.push(b);
        }
        nal
    }

    fn expected_annexb(nals: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for nal in nals {
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(nal);
        }
        out
    }

    fn packetize_stap_a(nals: &[&[u8]]) -> Vec<u8> {
        let mut out = vec![0x78]; // F=0, NRI=3, type=24
        for nal in nals {
            out.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            out.extend_from_slice(nal);
        }
        out
    }

    fn packetize_h264(nals: &[Vec<u8>], mtu: usize) -> Vec<(bool, Vec<u8>)> {
        let mut packets = Vec::new();
        let mut idx = 0;

        while idx < nals.len() {
            let nal = &nals[idx];
            if matches!(nal_type(nal), NAL_AUD | NAL_SPS | NAL_PPS) {
                let mut group: Vec<&[u8]> = vec![nal.as_slice()];
                let mut stap_len = 1 + 2 + nal.len();
                let mut next = idx + 1;
                while next < nals.len()
                    && matches!(nal_type(&nals[next]), NAL_AUD | NAL_SPS | NAL_PPS)
                {
                    let add = 2 + nals[next].len();
                    if stap_len + add > mtu {
                        break;
                    }
                    group.push(nals[next].as_slice());
                    stap_len += add;
                    next += 1;
                }
                if group.len() > 1 {
                    packets.push((false, packetize_stap_a(&group)));
                } else {
                    packets.push((false, nal.clone()));
                }
                idx = next;
                continue;
            }

            if nal.len() <= mtu {
                packets.push((false, nal.clone()));
            } else {
                let header = nal[0];
                let indicator = (header & 0xe0) | NAL_FU_A;
                let ntype = header & 0x1f;
                let body = &nal[1..];
                let chunk_size = mtu - 2;
                let total = body.len().div_ceil(chunk_size);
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
                    packets.push((false, pkt));
                }
            }
            idx += 1;
        }

        if let Some(last) = packets.last_mut() {
            last.0 = true;
        }
        packets
    }

    fn keyframe_nals(idr_len: usize, seed: u8) -> Vec<Vec<u8>> {
        vec![
            vec![0x09, 0x10],
            vec![0x67, 0x42, 0xc0, 0x28, 0xda],
            vec![0x68, 0xce, 0x38, 0x80],
            make_nal(0x65, idr_len, seed),
        ]
    }

    fn pframe_nals(slice_len: usize, seed: u8) -> Vec<Vec<u8>> {
        vec![vec![0x09, 0x30], make_nal(0x41, slice_len, seed)]
    }

    fn push_pkt(
        asm: &mut H264Assembler,
        seq: u64,
        timestamp: u64,
        marker: bool,
        payload: &[u8],
        arrival: Instant,
    ) -> Vec<AccessUnit> {
        asm.push(RtpIn {
            seq,
            timestamp,
            marker,
            payload,
            arrival,
        })
    }

    fn xorshift64(state: &mut u64) -> u64 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        x
    }

    fn shuffle_seeded<T>(slice: &mut [T], seed: &mut u64) {
        for i in (1..slice.len()).rev() {
            let j = (xorshift64(seed) as usize) % (i + 1);
            slice.swap(i, j);
        }
    }

    #[test]
    fn default_config_matches_design() {
        let cfg = AssemblerConfig::default();
        assert_eq!(cfg.max_hold, Duration::from_millis(250));
        assert_eq!(cfg.max_packets, 2048);
    }

    #[test]
    fn single_nal_unit() {
        let mut asm = H264Assembler::default();
        let t0 = Instant::now();
        let sps = vec![0x67, 0x42, 0xc0, 0x28];
        let pps = vec![0x68, 0xce];
        let idr = make_nal(0x65, 20, 1);

        assert!(push_pkt(&mut asm, 1, 1000, false, &sps, t0).is_empty());
        assert!(push_pkt(&mut asm, 2, 1000, false, &pps, t0).is_empty());
        let units = push_pkt(&mut asm, 3, 1000, true, &idr, t0);
        assert_eq!(units.len(), 1);
        assert!(units[0].keyframe);
        assert!(!units[0].after_loss);
        assert!(units[0].has_sps());
        assert!(units[0].has_pps());
        assert_eq!(units[0].data, expected_annexb(&[sps, pps, idr]));
    }

    #[test]
    fn stap_a_unit() {
        let mut asm = H264Assembler::default();
        let t0 = Instant::now();
        let nals = keyframe_nals(12, 3);
        let stap = packetize_stap_a(&[&nals[0], &nals[1], &nals[2], &nals[3]]);
        let units = push_pkt(&mut asm, 10, 3000, true, &stap, t0);
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].nal_types, vec![NAL_AUD, NAL_SPS, NAL_PPS, NAL_IDR]);
        assert_eq!(units[0].data, expected_annexb(&nals));
    }

    #[test]
    fn fu_a_reconstructs_header_and_body() {
        let mut asm = H264Assembler::default();
        let t0 = Instant::now();
        let idr = make_nal(0x65, 100, 7);
        let packets = packetize_h264(std::slice::from_ref(&idr), 20);
        assert!(packets.len() > 3);

        let mut out = Vec::new();
        for (i, (marker, payload)) in packets.iter().enumerate() {
            out.extend(push_pkt(
                &mut asm,
                50 + i as u64,
                9000,
                *marker,
                payload,
                t0,
            ));
        }
        assert_eq!(out.len(), 1);
        assert!(out[0].keyframe);
        assert_eq!(out[0].data, expected_annexb(&[idr]));
    }

    #[test]
    fn units_in_order_emit_with_zero_delay() {
        let mut asm = H264Assembler::default();
        let t0 = Instant::now();
        let kf = keyframe_nals(40, 1);
        let pf = pframe_nals(40, 2);

        let mut seq = 100;
        let kf_pkts = packetize_h264(&kf, 25);
        for (marker, payload) in &kf_pkts[..kf_pkts.len() - 1] {
            assert!(push_pkt(&mut asm, seq, 3000, *marker, payload, t0).is_empty());
            seq += 1;
        }
        let last_kf = kf_pkts.last().unwrap();
        let u1 = push_pkt(&mut asm, seq, 3000, last_kf.0, &last_kf.1, t0);
        seq += 1;
        assert_eq!(u1.len(), 1);
        assert_eq!(u1[0].data, expected_annexb(&kf));

        let pf_pkts = packetize_h264(&pf, 25);
        let mut u2 = Vec::new();
        for (marker, payload) in &pf_pkts {
            u2.extend(push_pkt(&mut asm, seq, 6000, *marker, payload, t0));
            seq += 1;
        }
        assert_eq!(u2.len(), 1);
        assert!(!u2[0].keyframe);
        assert!(u2[0].nal_types.contains(&NAL_SLICE));
        assert_eq!(u2[0].data, expected_annexb(&pf));
        assert_eq!(asm.poll_timeout(), None);
        assert_eq!(asm.stats().units, 2);
        assert_eq!(asm.stats().keyframes, 1);
    }

    #[test]
    fn packets_out_of_order_and_recovery() {
        let mut asm = H264Assembler::default();
        let t0 = Instant::now();
        let nals = keyframe_nals(60, 5);
        let pkts = packetize_h264(&nals, 25);
        assert_eq!(pkts.len(), 4);

        // Send 0, then 2 and 3 (gap at 1), then 1 (recovery).
        assert!(push_pkt(&mut asm, 0, 1000, pkts[0].0, &pkts[0].1, t0).is_empty());
        assert_eq!(asm.poll_timeout(), None);

        let t1 = t0 + Duration::from_millis(10);
        assert!(push_pkt(&mut asm, 2, 1000, pkts[2].0, &pkts[2].1, t1).is_empty());
        assert_eq!(asm.poll_timeout(), Some(t1 + Duration::from_millis(250)));

        let t2 = t0 + Duration::from_millis(20);
        assert!(push_pkt(&mut asm, 3, 1000, pkts[3].0, &pkts[3].1, t2).is_empty());
        assert_eq!(asm.poll_timeout(), Some(t1 + Duration::from_millis(250)));

        let t3 = t0 + Duration::from_millis(30);
        let out = push_pkt(&mut asm, 1, 1000, pkts[1].0, &pkts[1].1, t3);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, expected_annexb(&nals));
        assert_eq!(out[0].arrival, t2);
        assert_eq!(asm.poll_timeout(), None);
        assert_eq!(asm.stats().recovered_packets, 1);
        assert_eq!(asm.stats().lost_packets, 0);
        assert_eq!(asm.stats().dropped_units, 0);
    }

    #[test]
    fn gap_timeout_drops_unit_and_waits_for_keyframe() {
        let mut asm = H264Assembler::new(AssemblerConfig {
            max_hold: Duration::from_millis(100),
            max_packets: 64,
        });
        let t0 = Instant::now();

        // First keyframe: seq 0.
        let kf1 = keyframe_nals(10, 1);
        let kf1_stap = packetize_stap_a(&[&kf1[0], &kf1[1], &kf1[2], &kf1[3]]);
        assert_eq!(push_pkt(&mut asm, 0, 1000, true, &kf1_stap, t0).len(), 1);

        // Damaged P-frame: seq 1 lost, seq 2 present.
        let t1 = t0 + Duration::from_millis(33);
        let pf_slice = make_nal(0x41, 10, 2);
        assert!(push_pkt(&mut asm, 2, 2000, true, &pf_slice, t1).is_empty());

        // Intact P-frame after it: seq 3.
        let t2 = t0 + Duration::from_millis(66);
        let pf2 = packetize_stap_a(&[&[0x09, 0x30], &make_nal(0x41, 10, 3)]);
        assert!(push_pkt(&mut asm, 3, 3000, true, &pf2, t2).is_empty());

        // Next keyframe: seq 4.
        let t3 = t0 + Duration::from_millis(99);
        let kf2 = keyframe_nals(10, 4);
        let kf2_stap = packetize_stap_a(&[&kf2[0], &kf2[1], &kf2[2], &kf2[3]]);
        assert!(push_pkt(&mut asm, 4, 4000, true, &kf2_stap, t3).is_empty());

        assert_eq!(asm.poll_timeout(), Some(t1 + Duration::from_millis(100)));
        assert!(
            asm.handle_timeout(t1 + Duration::from_millis(99))
                .is_empty()
        );

        let out = asm.handle_timeout(t1 + Duration::from_millis(100));
        assert_eq!(out.len(), 1);
        assert!(out[0].keyframe);
        assert!(out[0].after_loss);
        assert_eq!(out[0].timestamp, 4000);
        assert_eq!(out[0].data, expected_annexb(&kf2));
        assert_eq!(asm.poll_timeout(), None);

        let stats = asm.stats();
        assert_eq!(stats.lost_packets, 1);
        assert_eq!(stats.dropped_units, 1);

        // Next P-frame clears after_loss.
        let pf3 = packetize_stap_a(&[&[0x09, 0x30], &make_nal(0x41, 10, 5)]);
        let out2 = push_pkt(&mut asm, 5, 5000, true, &pf3, t3);
        assert_eq!(out2.len(), 1);
        assert!(!out2[0].after_loss);
    }

    #[test]
    fn mid_unit_gap_timeout_drops_tail_of_damaged_unit() {
        let mut asm = H264Assembler::new(AssemblerConfig {
            max_hold: Duration::from_millis(50),
            max_packets: 64,
        });
        let t0 = Instant::now();

        let kf1 = keyframe_nals(8, 1);
        let kf1_stap = packetize_stap_a(&[&kf1[0], &kf1[1], &kf1[2], &kf1[3]]);
        assert_eq!(push_pkt(&mut asm, 0, 1000, true, &kf1_stap, t0).len(), 1);

        // Started P-frame: seq 1 arrives, seq 2 is absent, seq 3 ends it.
        assert!(push_pkt(&mut asm, 1, 2000, false, &[0x09, 0x30], t0).is_empty());
        let t1 = t0 + Duration::from_millis(10);
        assert!(push_pkt(&mut asm, 3, 2000, true, &make_nal(0x41, 6, 2), t1).is_empty());

        // Keyframe follows at seq 4.
        let kf2 = keyframe_nals(8, 3);
        let kf2_stap = packetize_stap_a(&[&kf2[0], &kf2[1], &kf2[2], &kf2[3]]);
        assert!(push_pkt(&mut asm, 4, 3000, true, &kf2_stap, t1).is_empty());

        let out = asm.handle_timeout(t1 + Duration::from_millis(50));
        assert_eq!(out.len(), 1);
        assert!(out[0].keyframe);
        assert!(out[0].after_loss);
        assert_eq!(out[0].data, expected_annexb(&kf2));
        assert_eq!(asm.stats().lost_packets, 1);
        assert_eq!(asm.stats().dropped_units, 1);
    }

    #[test]
    fn max_packets_ends_hold() {
        let mut asm = H264Assembler::new(AssemblerConfig {
            max_hold: Duration::from_secs(10),
            max_packets: 3,
        });
        let t0 = Instant::now();
        let kf = keyframe_nals(8, 1);
        let kf_stap = packetize_stap_a(&[&kf[0], &kf[1], &kf[2], &kf[3]]);
        assert_eq!(push_pkt(&mut asm, 0, 1000, true, &kf_stap, t0).len(), 1);

        // Gap at 1; buffer 2, 3, then 4 hits max_packets = 3.
        assert!(push_pkt(&mut asm, 2, 2000, true, &make_nal(0x41, 4, 2), t0).is_empty());
        assert!(push_pkt(&mut asm, 3, 3000, false, &[0x09, 0x10], t0).is_empty());
        let out = push_pkt(&mut asm, 4, 3000, true, &make_nal(0x65, 8, 9), t0);
        assert_eq!(out.len(), 1);
        assert!(out[0].after_loss);
        assert_eq!(asm.stats().dropped_units, 1);
        assert_eq!(asm.stats().lost_packets, 1);
    }

    #[test]
    fn waits_for_keyframe_at_start_without_counting_drop() {
        let mut asm = H264Assembler::default();
        let t0 = Instant::now();

        // Mid-unit fragment before any sure start is discarded.
        let mid_fu = vec![0x7c, 0x05, 1, 2, 3];
        assert!(push_pkt(&mut asm, 1, 500, true, &mid_fu, t0).is_empty());

        // Intact P-frame before first keyframe is discarded.
        let pf = packetize_stap_a(&[&[0x09, 0x30], &make_nal(0x41, 10, 1)]);
        assert!(push_pkt(&mut asm, 2, 1000, true, &pf, t0).is_empty());

        // First keyframe is emitted with after_loss = false.
        let kf = keyframe_nals(10, 2);
        let kf_stap = packetize_stap_a(&[&kf[0], &kf[1], &kf[2], &kf[3]]);
        let out = push_pkt(&mut asm, 3, 2000, true, &kf_stap, t0);
        assert_eq!(out.len(), 1);
        assert!(out[0].keyframe);
        assert!(!out[0].after_loss);
        assert_eq!(asm.stats().dropped_units, 0);
        assert_eq!(asm.stats().late_packets, 0);
    }

    #[test]
    fn late_and_duplicate_packets_are_counted() {
        let mut asm = H264Assembler::default();
        let t0 = Instant::now();
        let kf = keyframe_nals(8, 1);
        let kf_stap = packetize_stap_a(&[&kf[0], &kf[1], &kf[2], &kf[3]]);
        assert_eq!(push_pkt(&mut asm, 10, 1000, true, &kf_stap, t0).len(), 1);

        // Late packet below next_seq (11).
        assert!(push_pkt(&mut asm, 9, 500, true, &kf_stap, t0).is_empty());
        assert_eq!(asm.stats().late_packets, 1);

        // Duplicate while buffered.
        assert!(push_pkt(&mut asm, 11, 2000, false, &[0x09, 0x30], t0).is_empty());
        assert!(push_pkt(&mut asm, 11, 2000, false, &[0x09, 0x30], t0).is_empty());
        assert_eq!(asm.stats().duplicate_packets, 1);
    }

    #[test]
    fn bad_payloads_drop_unit_and_count_bad_packets() {
        let mut asm = H264Assembler::default();
        let t0 = Instant::now();
        let kf = keyframe_nals(8, 1);
        let kf_stap = packetize_stap_a(&[&kf[0], &kf[1], &kf[2], &kf[3]]);
        assert_eq!(push_pkt(&mut asm, 0, 1000, true, &kf_stap, t0).len(), 1);

        // FU-A with no start bit.
        let fu_no_start = vec![0x7c, 0x05, 1, 2];
        assert!(push_pkt(&mut asm, 1, 2000, true, &fu_no_start, t0).is_empty());
        assert_eq!(asm.stats().bad_packets, 1);
        assert_eq!(asm.stats().dropped_units, 1);

        // FU-A with both S and E bits set.
        let fu_both = vec![0x7c, 0xc5, 1, 2];
        assert!(push_pkt(&mut asm, 2, 3000, true, &fu_both, t0).is_empty());
        assert_eq!(asm.stats().bad_packets, 2);

        // STAP-A with truncated size.
        let bad_stap = vec![0x78, 0x00, 0x10, 0x67];
        assert!(push_pkt(&mut asm, 3, 4000, true, &bad_stap, t0).is_empty());
        assert_eq!(asm.stats().bad_packets, 3);

        // Unsupported type (STAP-B = 25).
        let stap_b = vec![25, 0, 1, 0, 1, 0x65];
        assert!(push_pkt(&mut asm, 4, 5000, true, &stap_b, t0).is_empty());
        assert_eq!(asm.stats().bad_packets, 4);

        // Unclosed FU-A at marker.
        let fu_start_only = vec![0x7c, 0x85, 1, 2];
        assert!(push_pkt(&mut asm, 5, 6000, true, &fu_start_only, t0).is_empty());
        assert_eq!(asm.stats().bad_packets, 5);
        assert_eq!(asm.stats().dropped_units, 5);

        // Recovery on next keyframe.
        let out = push_pkt(&mut asm, 6, 7000, true, &kf_stap, t0);
        assert_eq!(out.len(), 1);
        assert!(out[0].after_loss);
    }

    #[test]
    fn lost_marker_ends_unit_on_timestamp_change() {
        let mut asm = H264Assembler::default();
        let t0 = Instant::now();
        let kf = keyframe_nals(8, 1);
        let kf_stap = packetize_stap_a(&[&kf[0], &kf[1], &kf[2], &kf[3]]);
        let pf = pframe_nals(8, 2);
        let pf_stap = packetize_stap_a(&[&pf[0], &pf[1]]);

        // Marker absent on kf_stap.
        assert!(push_pkt(&mut asm, 0, 1000, false, &kf_stap, t0).is_empty());
        // Timestamp change emits the keyframe, and marker emits the P-frame.
        let out = push_pkt(&mut asm, 1, 4000, true, &pf_stap, t0);
        assert_eq!(out.len(), 2);
        assert!(out[0].keyframe);
        assert_eq!(out[0].timestamp, 1000);
        assert!(!out[1].keyframe);
        assert_eq!(out[1].timestamp, 4000);
        assert_eq!(asm.stats().dropped_units, 0);
    }

    #[test]
    fn extenders_and_sequence_wrap() {
        let mut seq_ext = SeqExtender::new();
        assert_eq!(seq_ext.extend(0), 1 << 16);
        assert_eq!(seq_ext.extend(65_535), (1 << 16) - 1);
        assert_eq!(seq_ext.extend(0), 1 << 16);
        assert_eq!(seq_ext.extend(1), (1 << 16) + 1);

        let mut ts_ext = TimestampExtender::new();
        assert_eq!(ts_ext.extend(0), 1 << 32);
        assert_eq!(ts_ext.extend(u32::MAX), (1 << 32) - 1);
        assert_eq!(ts_ext.extend(0), 1 << 32);
        assert_eq!(ts_ext.extend(3000), (1 << 32) + 3000);

        let mut asm = H264Assembler::default();
        let mut s = SeqExtender::new();
        let mut ts = TimestampExtender::new();
        let t0 = Instant::now();
        let mut raw_seq = 65_534u16;
        let mut raw_ts = u32::MAX - 1000;

        let kf = keyframe_nals(8, 1);
        let kf_stap = packetize_stap_a(&[&kf[0], &kf[1], &kf[2], &kf[3]]);
        let pf = pframe_nals(8, 2);
        let pf_stap = packetize_stap_a(&[&pf[0], &pf[1]]);

        let mut total = 0;
        for i in 0..6 {
            let payload = if i == 0 { &kf_stap } else { &pf_stap };
            let out = push_pkt(
                &mut asm,
                s.extend(raw_seq),
                ts.extend(raw_ts),
                true,
                payload,
                t0,
            );
            total += out.len();
            raw_seq = raw_seq.wrapping_add(1);
            raw_ts = raw_ts.wrapping_add(3000);
        }
        assert_eq!(total, 6);
        assert_eq!(asm.stats().dropped_units, 0);
        assert_eq!(asm.stats().late_packets, 0);
    }

    #[test]
    fn three_hundred_units_shuffled_in_windows_of_eight() {
        let mut expected = Vec::with_capacity(300);
        let mut stream = Vec::new();
        let mut seq_ext = SeqExtender::new();
        let mut ts_ext = TimestampExtender::new();
        let mut raw_seq = 65_500u16;
        let mut raw_ts = u32::MAX - 10_000;

        for i in 0..300u32 {
            let nals = if i == 0 {
                // Keep unit 0 at 8 packets with only packet 0 as a sure start
                // so any shuffle of the first window locks on packet 0.
                let mut list = vec![
                    vec![0x09, 0x10],
                    vec![0x67, 0x42, 0xc0, 0x28, 0xda],
                    vec![0x68, 0xce, 0x38, 0x80],
                ];
                for s in 0..7u8 {
                    list.push(make_nal(0x65, 20, s));
                }
                list
            } else if i % 30 == 0 {
                vec![
                    vec![0x09, 0x10],
                    vec![0x67, 0x42, 0xc0, 0x28, 0xda],
                    vec![0x68, 0xce, 0x38, 0x80],
                    make_nal(0x65, 180, (i & 0xff) as u8),
                    make_nal(0x65, 120, ((i + 1) & 0xff) as u8),
                ]
            } else {
                vec![
                    vec![0x09, 0x30],
                    make_nal(0x41, 100, (i & 0xff) as u8),
                    make_nal(0x41, 30, ((i + 3) & 0xff) as u8),
                ]
            };

            let ext_ts = ts_ext.extend(raw_ts);
            let is_kf = i % 30 == 0;
            expected.push((ext_ts, is_kf, expected_annexb(&nals)));

            for (marker, payload) in packetize_h264(&nals, 60) {
                stream.push(TestRtp {
                    seq: seq_ext.extend(raw_seq),
                    timestamp: ext_ts,
                    marker,
                    payload,
                });
                raw_seq = raw_seq.wrapping_add(1);
            }
            raw_ts = raw_ts.wrapping_add(3000);
        }

        let mut seed = 0x5eed_cafe_1234_5678u64;
        for window in stream.chunks_mut(8) {
            shuffle_seeded(window, &mut seed);
        }

        let mut asm = H264Assembler::default();
        let t0 = Instant::now();
        let mut received = Vec::with_capacity(300);
        for (idx, pkt) in stream.iter().enumerate() {
            let arrival = t0 + Duration::from_millis(idx as u64);
            received.extend(asm.push(RtpIn {
                seq: pkt.seq,
                timestamp: pkt.timestamp,
                marker: pkt.marker,
                payload: &pkt.payload,
                arrival,
            }));
        }

        assert_eq!(received.len(), 300);
        for (i, (unit, (exp_ts, exp_kf, exp_data))) in received.iter().zip(&expected).enumerate() {
            assert_eq!(unit.timestamp, *exp_ts, "unit {i} timestamp");
            assert_eq!(unit.keyframe, *exp_kf, "unit {i} keyframe");
            assert!(!unit.after_loss, "unit {i} after_loss");
            assert_eq!(unit.data, *exp_data, "unit {i} data");
        }
        let stats = asm.stats();
        assert_eq!(stats.units, 300);
        assert_eq!(stats.keyframes, 10);
        assert_eq!(stats.dropped_units, 0);
        assert_eq!(stats.lost_packets, 0);
        assert_eq!(stats.late_packets, 0);
        assert_eq!(stats.duplicate_packets, 0);
        assert_eq!(stats.bad_packets, 0);
        assert!(stats.recovered_packets > 0);
        assert_eq!(asm.poll_timeout(), None);
    }
}
