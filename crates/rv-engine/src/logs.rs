//! Log sources, byte-level line split, and active log and console streams.

use std::collections::VecDeque;

use rce_client::PortStream;
use serde::{Deserialize, Serialize};

pub use crate::views::LogLine;
use crate::{Error, Result};

/// The maximum number of bytes in one buffered log line before a split (16 KiB).
pub const MAX_LINE_BYTES: usize = 16 * 1024;

/// A named log stream source on a virtual device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogSource {
    /// The firmware log WebSocket (`firmware`).
    Firmware,
    /// The BrightScript debug console on port 8085 (`brightscript`).
    Brightscript,
    /// The SceneGraph console on port 8080 (`scenegraph`).
    Scenegraph,
    /// The screensaver console on port 8087 (`screensaver`).
    Screensaver,
}

impl LogSource {
    /// Return the TCP port of this source, or `None` for the firmware log.
    pub fn port(self) -> Option<u16> {
        match self {
            Self::Firmware => None,
            Self::Brightscript => Some(8085),
            Self::Scenegraph => Some(8080),
            Self::Screensaver => Some(8087),
        }
    }

    /// Return the lowercase name of this source.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Firmware => "firmware",
            Self::Brightscript => "brightscript",
            Self::Scenegraph => "scenegraph",
            Self::Screensaver => "screensaver",
        }
    }

    /// Return the [`LogSource`] for a lowercase name, or `None` when `text` is unknown.
    pub fn from_name(text: &str) -> Option<Self> {
        match text {
            "firmware" => Some(Self::Firmware),
            "brightscript" => Some(Self::Brightscript),
            "scenegraph" => Some(Self::Scenegraph),
            "screensaver" => Some(Self::Screensaver),
            _ => None,
        }
    }
}

/// Byte-level line splitter that strips one `\r` before `\n` and decodes full lines as UTF-8.
#[derive(Debug, Clone, Default)]
pub struct LineSplitter {
    buffer: Vec<u8>,
}

impl LineSplitter {
    /// Create an empty line splitter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append raw `bytes` and return each complete line or [`MAX_LINE_BYTES`] part.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for &byte in bytes {
            if byte == b'\n' {
                if self.buffer.last() == Some(&b'\r') {
                    self.buffer.pop();
                }
                lines.push(decode_and_clear(&mut self.buffer));
            } else {
                if self.buffer.len() == MAX_LINE_BYTES {
                    lines.push(decode_and_clear(&mut self.buffer));
                }
                self.buffer.push(byte);
            }
        }
        lines
    }

    /// Return the rest of the buffer as one line when it is not empty.
    pub fn finish(&mut self) -> Option<String> {
        if self.buffer.is_empty() {
            None
        } else {
            Some(decode_and_clear(&mut self.buffer))
        }
    }
}

fn decode_and_clear(buffer: &mut Vec<u8>) -> String {
    let text = String::from_utf8_lossy(buffer).into_owned();
    buffer.clear();
    text
}

/// Active line-oriented stream for a [`LogSource`].
#[derive(Debug)]
pub struct LogStream {
    stream: PortStream,
    source: LogSource,
    splitter: LineSplitter,
    queue: VecDeque<String>,
    ended: bool,
}

impl LogStream {
    pub(crate) fn new(stream: PortStream, source: LogSource) -> Self {
        Self {
            stream,
            source,
            splitter: LineSplitter::new(),
            queue: VecDeque::new(),
            ended: false,
        }
    }

    /// Return the log source of this stream.
    pub fn source(&self) -> LogSource {
        self.source
    }

    /// Read the next complete [`LogLine`], or `None` after the socket closes.
    pub async fn next_line(&mut self) -> Option<Result<LogLine>> {
        loop {
            if let Some(text) = self.queue.pop_front() {
                return Some(Ok(LogLine {
                    source: self.source.as_str().to_owned(),
                    port: self.source.port(),
                    text,
                    cursor: None,
                }));
            }
            if self.ended {
                return None;
            }
            match self.stream.recv().await {
                Some(Ok(bytes)) => {
                    self.queue.extend(self.splitter.push(&bytes));
                }
                Some(Err(err)) => {
                    return Some(Err(Error::from(err)));
                }
                None => {
                    self.ended = true;
                    let rest = self.splitter.finish()?;
                    self.queue.push_back(rest);
                }
            }
        }
    }

    /// Close the underlying WebSocket stream.
    pub async fn close(self) {
        let _ = self.stream.close().await;
    }
}

/// Active raw byte stream for a device console TCP port bridge.
#[derive(Debug)]
pub struct ConsoleStream {
    stream: PortStream,
    port: u16,
}

impl ConsoleStream {
    pub(crate) fn new(stream: PortStream, port: u16) -> Self {
        Self { stream, port }
    }

    /// Return the TCP port of this console stream.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Send `data` as one binary WebSocket frame.
    pub async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.stream.send(data).await.map_err(Error::from)
    }

    /// Read the next binary frame, or `None` after the socket closes.
    pub async fn next_chunk(&mut self) -> Option<Result<Vec<u8>>> {
        self.stream
            .recv()
            .await
            .map(|item| item.map(|bytes| bytes.to_vec()).map_err(Error::from))
    }

    /// Close the underlying WebSocket stream.
    pub async fn close(self) {
        let _ = self.stream.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::{LineSplitter, LogSource, MAX_LINE_BYTES};

    #[test]
    fn log_source_ports_and_names_match_design() {
        let cases = [
            (LogSource::Firmware, None, "firmware"),
            (LogSource::Brightscript, Some(8085), "brightscript"),
            (LogSource::Scenegraph, Some(8080), "scenegraph"),
            (LogSource::Screensaver, Some(8087), "screensaver"),
        ];
        for (source, port, name) in cases {
            assert_eq!(source.port(), port);
            assert_eq!(source.as_str(), name);
            assert_eq!(
                serde_json::to_string(&source).expect("serialize source"),
                format!("\"{name}\"")
            );
        }
    }

    #[test]
    fn line_splitter_handles_crlf_and_split_frames() {
        let mut splitter = LineSplitter::new();
        assert!(splitter.push(b"").is_empty());
        assert_eq!(splitter.push(b"one\r\ntwo\n"), vec!["one", "two"]);
        assert!(splitter.push(b"ab").is_empty());
        assert_eq!(splitter.push(b"c\r\nd\n"), vec!["abc", "d"]);
        assert!(splitter.push(b"split-cr\r").is_empty());
        assert_eq!(splitter.push(b"\n"), vec!["split-cr"]);
        assert_eq!(splitter.finish(), None);
    }

    #[test]
    fn line_splitter_handles_split_utf8_and_finish() {
        let mut splitter = LineSplitter::new();
        assert!(splitter.push(&[0xE2, 0x82]).is_empty());
        assert_eq!(splitter.push(&[0xAC, b'\n']), vec!["€"]);

        assert!(splitter.push(b"tail").is_empty());
        assert_eq!(splitter.finish().as_deref(), Some("tail"));
        assert_eq!(splitter.finish(), None);
    }

    #[test]
    fn line_splitter_cuts_lines_above_max_line_bytes() {
        let mut splitter = LineSplitter::new();
        let exact = vec![b'x'; MAX_LINE_BYTES];
        assert!(splitter.push(&exact).is_empty());
        assert_eq!(splitter.push(b"\n"), vec!["x".repeat(MAX_LINE_BYTES)]);

        let long = vec![b'a'; MAX_LINE_BYTES + 5];
        assert_eq!(splitter.push(&long), vec!["a".repeat(MAX_LINE_BYTES)]);
        assert_eq!(splitter.finish().as_deref(), Some("aaaaa"));
    }
}
