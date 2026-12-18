//! Bounded log line ring buffer with monotonic cursors.

use std::collections::VecDeque;

use crate::session::view::LogEntry;

/// Ring buffer of log lines for one [`crate::logs::LogSource`].
#[derive(Debug)]
pub(crate) struct LogBuffer {
    entries: VecDeque<LogEntry>,
    capacity: usize,
    last_cursor: u64,
    connected: bool,
}

impl LogBuffer {
    /// Create an empty log buffer that keeps at most `capacity` lines.
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            capacity,
            last_cursor: 0,
            connected: false,
        }
    }

    /// Append `text` and return its one-based cursor.
    pub(crate) fn push(&mut self, text: String) -> u64 {
        self.last_cursor = self.last_cursor.saturating_add(1);
        let cursor = self.last_cursor;
        if self.capacity > 0 {
            if self.entries.len() == self.capacity {
                self.entries.pop_front();
            }
            self.entries.push_back(LogEntry { cursor, text });
        }
        cursor
    }

    /// Return `(lines, next_cursor, dropped)` for lines with a cursor above `after`.
    pub(crate) fn page(&self, after: Option<u64>, limit: usize) -> (Vec<LogEntry>, u64, u64) {
        let base = after.unwrap_or(0);
        let evicted = self.last_cursor.saturating_sub(self.entries.len() as u64);
        let dropped = evicted.saturating_sub(base);
        let start = usize::try_from(base.saturating_sub(evicted))
            .unwrap_or(self.entries.len())
            .min(self.entries.len());

        let lines: Vec<LogEntry> = self.entries.range(start..).take(limit).cloned().collect();

        let next_cursor = match lines.last() {
            Some(last) => last.cursor,
            None => match after {
                Some(cursor) => cursor,
                None if self.entries.is_empty() => self.last_cursor,
                None => 0,
            },
        };

        (lines, next_cursor, dropped)
    }

    /// Record whether the log reader is currently connected.
    pub(crate) fn set_connected(&mut self, connected: bool) {
        self.connected = connected;
    }

    /// Return `true` when the log reader is currently connected.
    pub(crate) fn connected(&self) -> bool {
        self.connected
    }

    /// Return the count of lines currently kept in the buffer.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::LogBuffer;
    use crate::session::view::LogEntry;

    #[test]
    fn empty_buffer_returns_zero_or_after() {
        let mut buf = LogBuffer::new(4);
        assert_eq!(buf.len(), 0);
        assert!(!buf.connected());
        buf.set_connected(true);
        assert!(buf.connected());

        assert_eq!(buf.page(None, 10), (Vec::new(), 0, 0));
        assert_eq!(buf.page(Some(7), 10), (Vec::new(), 7, 0));
    }

    #[test]
    fn cursors_start_at_one_and_paging_respects_after_and_limit() {
        let mut buf = LogBuffer::new(10);
        assert_eq!(buf.push(String::from("a")), 1);
        assert_eq!(buf.push(String::from("b")), 2);
        assert_eq!(buf.push(String::from("c")), 3);
        assert_eq!(buf.len(), 3);

        let (lines, next, dropped) = buf.page(None, 2);
        assert_eq!(
            lines,
            vec![
                LogEntry {
                    cursor: 1,
                    text: String::from("a"),
                },
                LogEntry {
                    cursor: 2,
                    text: String::from("b"),
                },
            ]
        );
        assert_eq!(next, 2);
        assert_eq!(dropped, 0);

        let (lines, next, dropped) = buf.page(Some(2), 10);
        assert_eq!(
            lines,
            vec![LogEntry {
                cursor: 3,
                text: String::from("c"),
            }]
        );
        assert_eq!(next, 3);
        assert_eq!(dropped, 0);

        assert_eq!(buf.page(Some(3), 10), (Vec::new(), 3, 0));
        assert_eq!(buf.page(None, 0), (Vec::new(), 0, 0));
    }

    #[test]
    fn ring_overflow_reports_dropped_count() {
        let mut buf = LogBuffer::new(3);
        for value in 1..=5 {
            assert_eq!(buf.push(format!("line-{value}")), value);
        }
        assert_eq!(buf.len(), 3);

        let (lines, next, dropped) = buf.page(None, 10);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].cursor, 3);
        assert_eq!(lines[2].cursor, 5);
        assert_eq!(next, 5);
        assert_eq!(dropped, 2);

        let (_, next, dropped) = buf.page(Some(1), 10);
        assert_eq!(next, 5);
        assert_eq!(dropped, 1);

        let (lines, next, dropped) = buf.page(Some(2), 10);
        assert_eq!(lines.len(), 3);
        assert_eq!(next, 5);
        assert_eq!(dropped, 0);
    }
}
