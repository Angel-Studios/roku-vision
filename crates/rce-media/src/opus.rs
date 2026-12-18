//! Opus audio packet output and sequence-loss tracker.

use std::time::Instant;

/// One received Opus audio packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpusPacket {
    /// Extended RTP timestamp in 48 kHz clock ticks.
    pub timestamp: u64,
    /// Arrival instant of the packet.
    pub arrival: Instant,
    /// Whether at least one sequence number was absent before this packet.
    pub after_loss: bool,
    /// Raw Opus payload bytes.
    pub data: Vec<u8>,
}

/// Ordered audio path that counts lost and late Opus packets.
///
/// This path does no reorder and requests no NACK. It drops each packet whose
/// sequence number is equal to or less than the last accepted sequence number.
#[derive(Debug, Clone, Default)]
pub struct OpusPath {
    last_seq: Option<u64>,
    lost: u64,
    late: u64,
}

impl OpusPath {
    /// Make a new empty audio path.
    pub fn new() -> Self {
        Self::default()
    }

    /// Process one received RTP audio packet.
    ///
    /// Give `None` when the packet is late or a duplicate of the last packet.
    pub fn push(
        &mut self,
        seq: u64,
        timestamp: u64,
        payload: &[u8],
        arrival: Instant,
    ) -> Option<OpusPacket> {
        let after_loss = match self.last_seq {
            None => false,
            Some(last) if seq <= last => {
                self.late += 1;
                return None;
            }
            Some(last) => {
                let gap = seq - last - 1;
                self.lost += gap;
                gap > 0
            }
        };
        self.last_seq = Some(seq);
        Some(OpusPacket {
            timestamp,
            arrival,
            after_loss,
            data: payload.to_vec(),
        })
    }

    /// Give the total count of absent sequence numbers.
    pub fn lost(&self) -> u64 {
        self.lost
    }

    /// Give the total count of dropped late or duplicate packets.
    pub fn late(&self) -> u64 {
        self.late
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_in_order() {
        let mut path = OpusPath::new();
        let now = Instant::now();
        let p1 = path.push(10, 960, &[1, 2], now).expect("first packet");
        assert!(!p1.after_loss);
        assert_eq!(p1.timestamp, 960);
        assert_eq!(p1.data, vec![1, 2]);

        let p2 = path.push(11, 1920, &[3, 4], now).expect("second packet");
        assert!(!p2.after_loss);
        assert_eq!(path.lost(), 0);
        assert_eq!(path.late(), 0);
    }

    #[test]
    fn opus_gap_sets_after_loss_and_counts_lost() {
        let mut path = OpusPath::new();
        let now = Instant::now();
        assert!(path.push(100, 0, &[0xfc], now).is_some());

        let after_gap = path
            .push(104, 3840, &[0xfc, 0x01], now)
            .expect("packet after gap");
        assert!(after_gap.after_loss);
        assert_eq!(path.lost(), 3);
        assert_eq!(path.late(), 0);

        let next = path.push(105, 4800, &[0xfc, 0x02], now).expect("next");
        assert!(!next.after_loss);
    }

    #[test]
    fn opus_drops_late_and_duplicate_packets() {
        let mut path = OpusPath::new();
        let now = Instant::now();
        assert!(path.push(20, 0, &[1], now).is_some());
        assert!(path.push(20, 0, &[1], now).is_none());
        assert!(path.push(19, 0, &[2], now).is_none());
        assert_eq!(path.late(), 2);
        assert_eq!(path.lost(), 0);
    }
}
