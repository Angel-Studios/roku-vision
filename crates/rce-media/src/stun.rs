//! The STUN message codec (RFC 8489), TURN attributes (RFC 8656),
//! `ChannelData`, and `StreamFramer`.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use hmac::{Hmac, KeyInit as _, Mac as _};
use md5::{Digest as _, Md5};
use sha1::Sha1;

/// The fixed STUN magic cookie from RFC 8489 section 5.
pub const MAGIC_COOKIE: u32 = 0x2112_A442;

/// The 96-bit transaction identifier of a STUN message.
pub type TransactionId = [u8; 12];

const HEADER_LEN: usize = 20;
const ATTR_HEADER_LEN: usize = 4;
const INTEGRITY_LEN: usize = 20;
const FINGERPRINT_LEN: usize = 4;
const FINGERPRINT_XOR: u32 = 0x5354_554E;
const CHANNEL_HEADER_LEN: usize = 4;
const CHANNEL_MIN: u16 = 0x4000;
const CHANNEL_MAX: u16 = 0x4FFF;
const MAX_FRAME_LEN: usize = 64 * 1024;

const FAMILY_IPV4: u8 = 0x01;
const FAMILY_IPV6: u8 = 0x02;

const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_USERNAME: u16 = 0x0006;
const ATTR_MESSAGE_INTEGRITY: u16 = 0x0008;
const ATTR_ERROR_CODE: u16 = 0x0009;
const ATTR_CHANNEL_NUMBER: u16 = 0x000C;
const ATTR_LIFETIME: u16 = 0x000D;
const ATTR_XOR_PEER_ADDRESS: u16 = 0x0012;
const ATTR_DATA: u16 = 0x0013;
const ATTR_REALM: u16 = 0x0014;
const ATTR_NONCE: u16 = 0x0015;
const ATTR_XOR_RELAYED_ADDRESS: u16 = 0x0016;
const ATTR_REQUESTED_TRANSPORT: u16 = 0x0019;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
const ATTR_SOFTWARE: u16 = 0x8022;
const ATTR_FINGERPRINT: u16 = 0x8028;

/// A STUN or TURN message method (RFC 8489 and RFC 8656).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// STUN Binding (`0x001`).
    Binding,
    /// TURN Allocate (`0x003`).
    Allocate,
    /// TURN Refresh (`0x004`).
    Refresh,
    /// TURN Send (`0x006`).
    Send,
    /// TURN Data (`0x007`).
    Data,
    /// TURN CreatePermission (`0x008`).
    CreatePermission,
    /// TURN ChannelBind (`0x009`).
    ChannelBind,
}

impl Method {
    fn code(self) -> u16 {
        match self {
            Self::Binding => 0x001,
            Self::Allocate => 0x003,
            Self::Refresh => 0x004,
            Self::Send => 0x006,
            Self::Data => 0x007,
            Self::CreatePermission => 0x008,
            Self::ChannelBind => 0x009,
        }
    }

    fn from_code(code: u16) -> Result<Self, StunError> {
        match code {
            0x001 => Ok(Self::Binding),
            0x003 => Ok(Self::Allocate),
            0x004 => Ok(Self::Refresh),
            0x006 => Ok(Self::Send),
            0x007 => Ok(Self::Data),
            0x008 => Ok(Self::CreatePermission),
            0x009 => Ok(Self::ChannelBind),
            _ => Err(StunError::new(format!(
                "unsupported STUN method 0x{code:03x}"
            ))),
        }
    }
}

/// The class of a STUN message (RFC 8489 section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// A request (`0b00`).
    Request,
    /// An indication (`0b01`).
    Indication,
    /// A success response (`0b10`).
    Success,
    /// An error response (`0b11`).
    Error,
}

impl Class {
    fn bits(self) -> u16 {
        match self {
            Self::Request => 0b00,
            Self::Indication => 0b01,
            Self::Success => 0b10,
            Self::Error => 0b11,
        }
    }

    fn from_bits(bits: u16) -> Self {
        match bits {
            0b00 => Self::Request,
            0b01 => Self::Indication,
            0b10 => Self::Success,
            _ => Self::Error,
        }
    }
}

/// A decoded STUN or TURN attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attribute {
    /// `MAPPED-ADDRESS` (`0x0001`).
    MappedAddress(SocketAddr),
    /// `XOR-MAPPED-ADDRESS` (`0x0020`).
    XorMappedAddress(SocketAddr),
    /// `XOR-PEER-ADDRESS` (`0x0012`).
    XorPeerAddress(SocketAddr),
    /// `XOR-RELAYED-ADDRESS` (`0x0016`).
    XorRelayedAddress(SocketAddr),
    /// `USERNAME` (`0x0006`).
    Username(String),
    /// `REALM` (`0x0014`).
    Realm(String),
    /// `NONCE` (`0x0015`).
    Nonce(String),
    /// `ERROR-CODE` (`0x0009`).
    ErrorCode {
        /// The error code in the range 300 to 699.
        code: u16,
        /// The UTF-8 reason phrase.
        reason: String,
    },
    /// `LIFETIME` (`0x000D`) in seconds.
    Lifetime(u32),
    /// `REQUESTED-TRANSPORT` (`0x0019`), where `17` is UDP.
    RequestedTransport(u8),
    /// `CHANNEL-NUMBER` (`0x000C`).
    ChannelNumber(u16),
    /// `DATA` (`0x0013`).
    Data(Vec<u8>),
    /// `SOFTWARE` (`0x8022`).
    Software(String),
    /// `MESSAGE-INTEGRITY` (`0x0008`), HMAC-SHA1 over the message.
    MessageIntegrity([u8; INTEGRITY_LEN]),
    /// `FINGERPRINT` (`0x8028`), CRC-32 XOR `0x5354554e`.
    Fingerprint(u32),
    /// An attribute with an unrecognized type code.
    Unknown {
        /// The 16-bit attribute type code.
        kind: u16,
        /// The raw unpadded attribute value.
        value: Vec<u8>,
    },
}

/// A STUN or TURN message with its header fields and attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The message method.
    pub method: Method,
    /// The message class.
    pub class: Class,
    /// The 12-byte transaction identifier.
    pub transaction: TransactionId,
    /// The message attributes in wire order.
    pub attributes: Vec<Attribute>,
}

impl Message {
    /// Create a new message with no attributes.
    pub fn new(method: Method, class: Class, transaction: TransactionId) -> Self {
        Self {
            method,
            class,
            transaction,
            attributes: Vec::new(),
        }
    }

    /// Return the first `MAPPED-ADDRESS` value.
    pub fn mapped_address(&self) -> Option<SocketAddr> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::MappedAddress(addr) => Some(*addr),
            _ => None,
        })
    }

    /// Return the first `XOR-MAPPED-ADDRESS` value.
    pub fn xor_mapped_address(&self) -> Option<SocketAddr> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::XorMappedAddress(addr) => Some(*addr),
            _ => None,
        })
    }

    /// Return the first `XOR-PEER-ADDRESS` value.
    pub fn xor_peer_address(&self) -> Option<SocketAddr> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::XorPeerAddress(addr) => Some(*addr),
            _ => None,
        })
    }

    /// Return the first `XOR-RELAYED-ADDRESS` value.
    pub fn xor_relayed_address(&self) -> Option<SocketAddr> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::XorRelayedAddress(addr) => Some(*addr),
            _ => None,
        })
    }

    /// Return the first `USERNAME` value.
    pub fn username(&self) -> Option<&str> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Username(value) => Some(value.as_str()),
            _ => None,
        })
    }

    /// Return the first `REALM` value.
    pub fn realm(&self) -> Option<&str> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Realm(value) => Some(value.as_str()),
            _ => None,
        })
    }

    /// Return the first `NONCE` value.
    pub fn nonce(&self) -> Option<&str> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Nonce(value) => Some(value.as_str()),
            _ => None,
        })
    }

    /// Return the first `ERROR-CODE` number and reason text.
    pub fn error_code(&self) -> Option<(u16, &str)> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::ErrorCode { code, reason } => Some((*code, reason.as_str())),
            _ => None,
        })
    }

    /// Return the first `LIFETIME` value in seconds.
    pub fn lifetime(&self) -> Option<u32> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Lifetime(value) => Some(*value),
            _ => None,
        })
    }

    /// Return the first `REQUESTED-TRANSPORT` protocol number.
    pub fn requested_transport(&self) -> Option<u8> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::RequestedTransport(value) => Some(*value),
            _ => None,
        })
    }

    /// Return the first `CHANNEL-NUMBER` value.
    pub fn channel_number(&self) -> Option<u16> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::ChannelNumber(value) => Some(*value),
            _ => None,
        })
    }

    /// Return the first `DATA` payload.
    pub fn data(&self) -> Option<&[u8]> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Data(value) => Some(value.as_slice()),
            _ => None,
        })
    }

    /// Return the first `SOFTWARE` value.
    pub fn software(&self) -> Option<&str> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Software(value) => Some(value.as_str()),
            _ => None,
        })
    }

    /// Return the first `MESSAGE-INTEGRITY` digest.
    pub fn message_integrity(&self) -> Option<[u8; INTEGRITY_LEN]> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::MessageIntegrity(value) => Some(*value),
            _ => None,
        })
    }

    /// Return the first `FINGERPRINT` value.
    pub fn fingerprint(&self) -> Option<u32> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Fingerprint(value) => Some(*value),
            _ => None,
        })
    }

    /// Encode this message to bytes.
    ///
    /// This method skips any `MessageIntegrity` or `Fingerprint` entry in
    /// `attributes`. When `key` is `Some`, it adds `MESSAGE-INTEGRITY`. It
    /// then adds `FINGERPRINT`.
    pub fn encode(&self, key: Option<&[u8]>) -> Vec<u8> {
        let mut buf = Vec::with_capacity(64);
        buf.extend_from_slice(&encode_type(self.method, self.class).to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes());
        buf.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        buf.extend_from_slice(&self.transaction);

        for attr in &self.attributes {
            encode_attribute(&mut buf, attr, &self.transaction);
        }

        if let Some(key) = key {
            let body_len =
                checked_body_len(buf.len() - HEADER_LEN + ATTR_HEADER_LEN + INTEGRITY_LEN);
            buf[2..4].copy_from_slice(&body_len.to_be_bytes());
            let digest = compute_hmac(key, &buf);
            write_attr(&mut buf, ATTR_MESSAGE_INTEGRITY, &digest);
        }

        let body_len = checked_body_len(buf.len() - HEADER_LEN + ATTR_HEADER_LEN + FINGERPRINT_LEN);
        buf[2..4].copy_from_slice(&body_len.to_be_bytes());
        let fingerprint = crc32fast::hash(&buf) ^ FINGERPRINT_XOR;
        write_attr(&mut buf, ATTR_FINGERPRINT, &fingerprint.to_be_bytes());

        buf
    }

    /// Decode a STUN message from a complete byte slice.
    ///
    /// This method ignores attributes after `MESSAGE-INTEGRITY`, except
    /// `FINGERPRINT`. When `FINGERPRINT` is present, it checks the CRC-32 value.
    pub fn decode(bytes: &[u8]) -> Result<Message, StunError> {
        if bytes.len() < HEADER_LEN {
            return Err(StunError::new("STUN message is shorter than 20 bytes"));
        }
        if bytes[0] & 0xC0 != 0 {
            return Err(StunError::new("STUN message top two bits are not zero"));
        }
        if bytes[4..8] != MAGIC_COOKIE.to_be_bytes() {
            return Err(StunError::new("STUN magic cookie is not valid"));
        }

        let msg_type = u16::from_be_bytes([bytes[0], bytes[1]]);
        let msg_len = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
        if !msg_len.is_multiple_of(4) {
            return Err(StunError::new("STUN message length is not a multiple of 4"));
        }
        if HEADER_LEN + msg_len != bytes.len() {
            return Err(StunError::new(
                "STUN message length does not match the data length",
            ));
        }

        let (method, class) = decode_type(msg_type)?;
        let mut transaction = [0u8; 12];
        transaction.copy_from_slice(&bytes[8..20]);

        let mut attributes = Vec::new();
        let mut offset = HEADER_LEN;
        let mut seen_integrity = false;

        while offset < bytes.len() {
            if offset + ATTR_HEADER_LEN > bytes.len() {
                return Err(StunError::new("STUN attribute header is truncated"));
            }
            let kind = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]);
            let len = usize::from(u16::from_be_bytes([bytes[offset + 2], bytes[offset + 3]]));
            let padded = len + pad4(len);
            let value_start = offset + ATTR_HEADER_LEN;
            let value_end = value_start + len;
            let next_offset = value_start + padded;
            if next_offset > bytes.len() {
                return Err(StunError::new("STUN attribute value is truncated"));
            }

            let value = &bytes[value_start..value_end];
            if seen_integrity && kind != ATTR_FINGERPRINT {
                offset = next_offset;
                continue;
            }

            let attr = decode_attribute(kind, value, &transaction)?;
            if kind == ATTR_MESSAGE_INTEGRITY {
                seen_integrity = true;
            } else if let Attribute::Fingerprint(expected) = attr {
                let actual = crc32fast::hash(&bytes[..offset]) ^ FINGERPRINT_XOR;
                if actual != expected {
                    return Err(StunError::new("STUN fingerprint does not match"));
                }
                attributes.push(attr);
                break;
            }

            attributes.push(attr);
            offset = next_offset;
        }

        Ok(Message {
            method,
            class,
            transaction,
            attributes,
        })
    }

    /// Check `MESSAGE-INTEGRITY` with `key` on the raw message bytes.
    pub fn check_integrity(bytes: &[u8], key: &[u8]) -> bool {
        if !is_stun(bytes) {
            return false;
        }
        let msg_len = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
        if !msg_len.is_multiple_of(4) || HEADER_LEN + msg_len != bytes.len() {
            return false;
        }

        let mut offset = HEADER_LEN;
        while offset + ATTR_HEADER_LEN <= bytes.len() {
            let kind = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]);
            let len = usize::from(u16::from_be_bytes([bytes[offset + 2], bytes[offset + 3]]));
            let value_start = offset + ATTR_HEADER_LEN;
            let next_offset = value_start + len + pad4(len);
            if next_offset > bytes.len() {
                return false;
            }

            if kind == ATTR_MESSAGE_INTEGRITY {
                if len != INTEGRITY_LEN {
                    return false;
                }
                let Ok(adjusted) =
                    u16::try_from(offset - HEADER_LEN + ATTR_HEADER_LEN + INTEGRITY_LEN)
                else {
                    return false;
                };
                let mut mac = match Hmac::<Sha1>::new_from_slice(key) {
                    Ok(mac) => mac,
                    Err(_) => return false,
                };
                mac.update(&bytes[0..2]);
                mac.update(&adjusted.to_be_bytes());
                mac.update(&bytes[4..offset]);
                let actual: [u8; INTEGRITY_LEN] = mac.finalize().into_bytes().into();
                return actual.as_slice() == &bytes[value_start..value_start + INTEGRITY_LEN];
            }

            offset = next_offset;
        }

        false
    }
}

/// Compute the 16-byte STUN long-term key (`MD5(username:realm:password)`).
///
/// This function does not apply SASLprep.
pub fn long_term_key(username: &str, realm: &str, password: &str) -> [u8; 16] {
    let mut hasher = Md5::new();
    hasher.update(username.as_bytes());
    hasher.update(b":");
    hasher.update(realm.as_bytes());
    hasher.update(b":");
    hasher.update(password.as_bytes());
    hasher.finalize().into()
}

/// Return `true` when `bytes` starts with `0b00` and the STUN magic cookie.
pub fn is_stun(bytes: &[u8]) -> bool {
    bytes.len() >= HEADER_LEN && (bytes[0] & 0xC0) == 0 && bytes[4..8] == MAGIC_COOKIE.to_be_bytes()
}

/// A TURN `ChannelData` message (RFC 8656 section 12.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelData<'a> {
    /// The channel number in the range `0x4000` to `0x4FFF`.
    pub channel: u16,
    /// The unpadded payload slice.
    pub data: &'a [u8],
}

impl ChannelData<'_> {
    /// Decode a `ChannelData` frame, with or with no 4-byte padding.
    pub fn decode(bytes: &[u8]) -> Result<ChannelData<'_>, StunError> {
        if bytes.len() < CHANNEL_HEADER_LEN {
            return Err(StunError::new("ChannelData frame is shorter than 4 bytes"));
        }
        let channel = u16::from_be_bytes([bytes[0], bytes[1]]);
        if !(CHANNEL_MIN..=CHANNEL_MAX).contains(&channel) {
            return Err(StunError::new(format!(
                "ChannelData channel 0x{channel:04x} is out of range"
            )));
        }
        let len = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
        let unpadded = CHANNEL_HEADER_LEN + len;
        let padded = unpadded + pad4(len);
        if bytes.len() < unpadded {
            return Err(StunError::new("ChannelData payload is truncated"));
        }
        if bytes.len() > padded {
            return Err(StunError::new("ChannelData frame has extra bytes"));
        }
        Ok(ChannelData {
            channel,
            data: &bytes[CHANNEL_HEADER_LEN..unpadded],
        })
    }

    /// Encode a `ChannelData` frame, and pad to a 4-byte boundary when `pad` is `true`.
    pub fn encode(channel: u16, data: &[u8], pad: bool) -> Vec<u8> {
        let len = u16::try_from(data.len()).expect("ChannelData payload exceeds 65535 bytes");
        let pad_len = if pad { pad4(data.len()) } else { 0 };
        let mut buf = Vec::with_capacity(CHANNEL_HEADER_LEN + data.len() + pad_len);
        buf.extend_from_slice(&channel.to_be_bytes());
        buf.extend_from_slice(&len.to_be_bytes());
        buf.extend_from_slice(data);
        buf.resize(buf.len() + pad_len, 0);
        buf
    }
}

/// A frame buffer for STUN and `ChannelData` over a byte stream (RFC 8656 section 12.5).
#[derive(Debug, Default)]
pub struct StreamFramer {
    buf: Vec<u8>,
}

impl StreamFramer {
    /// Create an empty stream framer.
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Append bytes from the stream to the internal buffer.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Return the next full STUN message or `ChannelData` frame with no padding.
    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>, StunError> {
        if self.buf.is_empty() {
            return Ok(None);
        }

        match self.buf[0] >> 6 {
            0b00 => {
                if self.buf.len() < 4 {
                    return Ok(None);
                }
                let len = usize::from(u16::from_be_bytes([self.buf[2], self.buf[3]]));
                if !len.is_multiple_of(4) {
                    return Err(StunError::new("STUN message length is not a multiple of 4"));
                }
                let wire_len = HEADER_LEN + len;
                if wire_len > MAX_FRAME_LEN {
                    return Err(StunError::new("STUN frame exceeds 64 KiB"));
                }
                if self.buf.len() < wire_len {
                    return Ok(None);
                }
                let frame = self.buf.drain(..wire_len).collect();
                Ok(Some(frame))
            }
            0b01 => {
                if self.buf.len() < CHANNEL_HEADER_LEN {
                    return Ok(None);
                }
                let len = usize::from(u16::from_be_bytes([self.buf[2], self.buf[3]]));
                let unpadded = CHANNEL_HEADER_LEN + len;
                let wire_len = unpadded + pad4(len);
                if wire_len > MAX_FRAME_LEN {
                    return Err(StunError::new("ChannelData frame exceeds 64 KiB"));
                }
                if self.buf.len() < wire_len {
                    return Ok(None);
                }
                let mut frame: Vec<u8> = self.buf.drain(..wire_len).collect();
                frame.truncate(unpadded);
                Ok(Some(frame))
            }
            _ => Err(StunError::new(format!(
                "unknown stream frame prefix 0x{:02x}",
                self.buf[0]
            ))),
        }
    }
}

/// An error returned by the STUN codec or stream framer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StunError(String);

impl StunError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for StunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StunError {}

fn pad4(len: usize) -> usize {
    (4 - (len & 3)) & 3
}

fn checked_body_len(len: usize) -> u16 {
    u16::try_from(len).expect("STUN message body exceeds 65535 bytes")
}

fn encode_type(method: Method, class: Class) -> u16 {
    let m = method.code();
    let c = class.bits();
    (m & 0x000F) | ((c & 0x01) << 4) | ((m & 0x0070) << 1) | ((c & 0x02) << 7) | ((m & 0x0F80) << 2)
}

fn decode_type(raw: u16) -> Result<(Method, Class), StunError> {
    let method_code = (raw & 0x000F) | ((raw & 0x00E0) >> 1) | ((raw & 0x3E00) >> 2);
    let class_bits = ((raw & 0x0010) >> 4) | ((raw & 0x0100) >> 7);
    Ok((
        Method::from_code(method_code)?,
        Class::from_bits(class_bits),
    ))
}

fn compute_hmac(key: &[u8], data: &[u8]) -> [u8; INTEGRITY_LEN] {
    let mut mac = Hmac::<Sha1>::new_from_slice(key).expect("HMAC accepts a key of any length");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

fn write_attr(buf: &mut Vec<u8>, kind: u16, value: &[u8]) {
    let len = u16::try_from(value.len()).expect("STUN attribute exceeds 65535 bytes");
    buf.extend_from_slice(&kind.to_be_bytes());
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(value);
    buf.resize(buf.len() + pad4(value.len()), 0);
}

fn encode_attribute(buf: &mut Vec<u8>, attr: &Attribute, transaction: &TransactionId) {
    match attr {
        Attribute::MappedAddress(addr) => {
            let mut raw = Vec::with_capacity(20);
            encode_addr(&mut raw, *addr, None);
            write_attr(buf, ATTR_MAPPED_ADDRESS, &raw);
        }
        Attribute::XorMappedAddress(addr) => {
            let mut raw = Vec::with_capacity(20);
            encode_addr(&mut raw, *addr, Some(transaction));
            write_attr(buf, ATTR_XOR_MAPPED_ADDRESS, &raw);
        }
        Attribute::XorPeerAddress(addr) => {
            let mut raw = Vec::with_capacity(20);
            encode_addr(&mut raw, *addr, Some(transaction));
            write_attr(buf, ATTR_XOR_PEER_ADDRESS, &raw);
        }
        Attribute::XorRelayedAddress(addr) => {
            let mut raw = Vec::with_capacity(20);
            encode_addr(&mut raw, *addr, Some(transaction));
            write_attr(buf, ATTR_XOR_RELAYED_ADDRESS, &raw);
        }
        Attribute::Username(value) => write_attr(buf, ATTR_USERNAME, value.as_bytes()),
        Attribute::Realm(value) => write_attr(buf, ATTR_REALM, value.as_bytes()),
        Attribute::Nonce(value) => write_attr(buf, ATTR_NONCE, value.as_bytes()),
        Attribute::ErrorCode { code, reason } => {
            let class = (code / 100) as u8;
            let number = (code % 100) as u8;
            let mut raw = Vec::with_capacity(4 + reason.len());
            raw.extend_from_slice(&[0, 0, class & 0x07, number]);
            raw.extend_from_slice(reason.as_bytes());
            write_attr(buf, ATTR_ERROR_CODE, &raw);
        }
        Attribute::Lifetime(value) => write_attr(buf, ATTR_LIFETIME, &value.to_be_bytes()),
        Attribute::RequestedTransport(protocol) => {
            write_attr(buf, ATTR_REQUESTED_TRANSPORT, &[*protocol, 0, 0, 0]);
        }
        Attribute::ChannelNumber(channel) => {
            let [hi, lo] = channel.to_be_bytes();
            write_attr(buf, ATTR_CHANNEL_NUMBER, &[hi, lo, 0, 0]);
        }
        Attribute::Data(value) => write_attr(buf, ATTR_DATA, value),
        Attribute::Software(value) => write_attr(buf, ATTR_SOFTWARE, value.as_bytes()),
        Attribute::MessageIntegrity(_) | Attribute::Fingerprint(_) => {}
        Attribute::Unknown { kind, value } => write_attr(buf, *kind, value),
    }
}

fn decode_attribute(
    kind: u16,
    value: &[u8],
    transaction: &TransactionId,
) -> Result<Attribute, StunError> {
    match kind {
        ATTR_MAPPED_ADDRESS => Ok(Attribute::MappedAddress(decode_addr(value, None)?)),
        ATTR_XOR_MAPPED_ADDRESS => Ok(Attribute::XorMappedAddress(decode_addr(
            value,
            Some(transaction),
        )?)),
        ATTR_XOR_PEER_ADDRESS => Ok(Attribute::XorPeerAddress(decode_addr(
            value,
            Some(transaction),
        )?)),
        ATTR_XOR_RELAYED_ADDRESS => Ok(Attribute::XorRelayedAddress(decode_addr(
            value,
            Some(transaction),
        )?)),
        ATTR_USERNAME => Ok(Attribute::Username(decode_utf8(value)?)),
        ATTR_REALM => Ok(Attribute::Realm(decode_utf8(value)?)),
        ATTR_NONCE => Ok(Attribute::Nonce(decode_utf8(value)?)),
        ATTR_ERROR_CODE => {
            if value.len() < 4 {
                return Err(StunError::new(
                    "ERROR-CODE attribute is shorter than 4 bytes",
                ));
            }
            let class = value[2] & 0x07;
            let number = value[3];
            if !(3..=6).contains(&class) || number > 99 {
                return Err(StunError::new("ERROR-CODE value is out of range"));
            }
            let code = u16::from(class) * 100 + u16::from(number);
            let reason = decode_utf8(&value[4..])?;
            Ok(Attribute::ErrorCode { code, reason })
        }
        ATTR_LIFETIME => {
            let raw: [u8; 4] = value
                .try_into()
                .map_err(|_| StunError::new("LIFETIME attribute must be 4 bytes"))?;
            Ok(Attribute::Lifetime(u32::from_be_bytes(raw)))
        }
        ATTR_REQUESTED_TRANSPORT => {
            if value.len() != 4 {
                return Err(StunError::new(
                    "REQUESTED-TRANSPORT attribute must be 4 bytes",
                ));
            }
            Ok(Attribute::RequestedTransport(value[0]))
        }
        ATTR_CHANNEL_NUMBER => {
            if value.len() != 4 {
                return Err(StunError::new("CHANNEL-NUMBER attribute must be 4 bytes"));
            }
            Ok(Attribute::ChannelNumber(u16::from_be_bytes([
                value[0], value[1],
            ])))
        }
        ATTR_DATA => Ok(Attribute::Data(value.to_vec())),
        ATTR_SOFTWARE => Ok(Attribute::Software(decode_utf8(value)?)),
        ATTR_MESSAGE_INTEGRITY => {
            let raw: [u8; INTEGRITY_LEN] = value
                .try_into()
                .map_err(|_| StunError::new("MESSAGE-INTEGRITY attribute must be 20 bytes"))?;
            Ok(Attribute::MessageIntegrity(raw))
        }
        ATTR_FINGERPRINT => {
            let raw: [u8; FINGERPRINT_LEN] = value
                .try_into()
                .map_err(|_| StunError::new("FINGERPRINT attribute must be 4 bytes"))?;
            Ok(Attribute::Fingerprint(u32::from_be_bytes(raw)))
        }
        _ => Ok(Attribute::Unknown {
            kind,
            value: value.to_vec(),
        }),
    }
}

fn decode_utf8(value: &[u8]) -> Result<String, StunError> {
    std::str::from_utf8(value)
        .map(str::to_owned)
        .map_err(|_| StunError::new("STUN string attribute is not valid UTF-8"))
}

fn encode_addr(out: &mut Vec<u8>, addr: SocketAddr, xor: Option<&TransactionId>) {
    let cookie = MAGIC_COOKIE.to_be_bytes();
    let port_mask = if xor.is_some() {
        (MAGIC_COOKIE >> 16) as u16
    } else {
        0
    };
    let port = addr.port() ^ port_mask;

    match addr.ip() {
        IpAddr::V4(ip) => {
            let mut octets = ip.octets();
            if xor.is_some() {
                for i in 0..4 {
                    octets[i] ^= cookie[i];
                }
            }
            out.extend_from_slice(&[0, FAMILY_IPV4]);
            out.extend_from_slice(&port.to_be_bytes());
            out.extend_from_slice(&octets);
        }
        IpAddr::V6(ip) => {
            let mut octets = ip.octets();
            if let Some(transaction) = xor {
                let mut mask = [0u8; 16];
                mask[0..4].copy_from_slice(&cookie);
                mask[4..16].copy_from_slice(transaction);
                for i in 0..16 {
                    octets[i] ^= mask[i];
                }
            }
            out.extend_from_slice(&[0, FAMILY_IPV6]);
            out.extend_from_slice(&port.to_be_bytes());
            out.extend_from_slice(&octets);
        }
    }
}

fn decode_addr(value: &[u8], xor: Option<&TransactionId>) -> Result<SocketAddr, StunError> {
    if value.len() < 4 {
        return Err(StunError::new("STUN address attribute is truncated"));
    }
    let family = value[1];
    let cookie = MAGIC_COOKIE.to_be_bytes();
    let port_mask = if xor.is_some() {
        (MAGIC_COOKIE >> 16) as u16
    } else {
        0
    };
    let port = u16::from_be_bytes([value[2], value[3]]) ^ port_mask;

    match family {
        FAMILY_IPV4 => {
            let mut octets: [u8; 4] = value[4..]
                .try_into()
                .map_err(|_| StunError::new("IPv4 address attribute must be 8 bytes"))?;
            if xor.is_some() {
                for i in 0..4 {
                    octets[i] ^= cookie[i];
                }
            }
            Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(octets)), port))
        }
        FAMILY_IPV6 => {
            let mut octets: [u8; 16] = value[4..]
                .try_into()
                .map_err(|_| StunError::new("IPv6 address attribute must be 20 bytes"))?;
            if let Some(transaction) = xor {
                let mut mask = [0u8; 16];
                mask[0..4].copy_from_slice(&cookie);
                mask[4..16].copy_from_slice(transaction);
                for i in 0..16 {
                    octets[i] ^= mask[i];
                }
            }
            Ok(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        _ => Err(StunError::new(format!(
            "unsupported STUN address family 0x{family:02x}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

    use super::{
        ATTR_HEADER_LEN, ATTR_MESSAGE_INTEGRITY, Attribute, ChannelData, Class, FINGERPRINT_XOR,
        HEADER_LEN, MAGIC_COOKIE, Message, Method, StreamFramer, is_stun, long_term_key,
    };

    const SHORT_TERM_KEY: &[u8] = b"VOkJxbRl1RmTxUk/WvJxBt";

    fn from_hex(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        let (pairs, remainder) = digits.as_chunks::<2>();
        assert!(remainder.is_empty(), "hex string must have even length");
        pairs
            .iter()
            .map(|pair| {
                let hi = (pair[0] as char).to_digit(16).expect("hex digit");
                let lo = (pair[1] as char).to_digit(16).expect("hex digit");
                ((hi << 4) | lo) as u8
            })
            .collect()
    }

    #[test]
    fn rfc5769_2_1_sample_request() {
        let raw = from_hex(
            "00 01 00 58 \
             21 12 a4 42 \
             b7 e7 a7 01 bc 34 d6 86 fa 87 df ae \
             80 22 00 10 53 54 55 4e 20 74 65 73 74 20 63 6c 69 65 6e 74 \
             00 24 00 04 6e 00 01 ff \
             80 29 00 08 93 2f f9 b1 51 26 3b 36 \
             00 06 00 09 65 76 74 6a 3a 68 36 76 59 20 20 20 \
             00 08 00 14 9a ea a7 0c bf d8 cb 56 78 1e f2 b5 b2 d3 f2 49 c1 b5 71 a2 \
             80 28 00 04 e5 7a 3b cf",
        );

        let msg = Message::decode(&raw).expect("valid RFC 5769 2.1 request");
        assert_eq!(msg.method, Method::Binding);
        assert_eq!(msg.class, Class::Request);
        assert_eq!(
            msg.transaction,
            [
                0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae
            ]
        );
        assert_eq!(msg.software(), Some("STUN test client"));
        assert_eq!(msg.username(), Some("evtj:h6vY"));
        assert_eq!(
            msg.attributes[1],
            Attribute::Unknown {
                kind: 0x0024,
                value: vec![0x6e, 0x00, 0x01, 0xff],
            }
        );
        assert_eq!(
            msg.attributes[2],
            Attribute::Unknown {
                kind: 0x8029,
                value: vec![0x93, 0x2f, 0xf9, 0xb1, 0x51, 0x26, 0x3b, 0x36],
            }
        );
        assert_eq!(
            msg.message_integrity(),
            Some(
                from_hex("9a ea a7 0c bf d8 cb 56 78 1e f2 b5 b2 d3 f2 49 c1 b5 71 a2")
                    .try_into()
                    .unwrap()
            )
        );
        assert_eq!(msg.fingerprint(), Some(0xe57a_3bcf));
        assert!(Message::check_integrity(&raw, SHORT_TERM_KEY));
    }

    #[test]
    fn rfc5769_2_2_ipv4_response() {
        let raw = from_hex(
            "01 01 00 3c \
             21 12 a4 42 \
             b7 e7 a7 01 bc 34 d6 86 fa 87 df ae \
             80 22 00 0b 74 65 73 74 20 76 65 63 74 6f 72 20 \
             00 20 00 08 00 01 a1 47 e1 12 a6 43 \
             00 08 00 14 2b 91 f5 99 fd 9e 90 c3 8c 74 89 f9 2a f9 ba 53 f0 6b e7 d7 \
             80 28 00 04 c0 7d 4c 96",
        );

        let msg = Message::decode(&raw).expect("valid RFC 5769 2.2 response");
        assert_eq!(msg.method, Method::Binding);
        assert_eq!(msg.class, Class::Success);
        assert_eq!(msg.software(), Some("test vector"));
        assert_eq!(
            msg.xor_mapped_address(),
            Some(SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 32853)))
        );
        assert_eq!(msg.fingerprint(), Some(0xc07d_4c96));
        assert!(Message::check_integrity(&raw, SHORT_TERM_KEY));
    }

    #[test]
    fn rfc5769_2_3_ipv6_response() {
        let raw = from_hex(
            "01 01 00 48 \
             21 12 a4 42 \
             b7 e7 a7 01 bc 34 d6 86 fa 87 df ae \
             80 22 00 0b 74 65 73 74 20 76 65 63 74 6f 72 20 \
             00 20 00 14 00 02 a1 47 01 13 a9 fa a5 d3 f1 79 bc 25 f4 b5 be d2 b9 d9 \
             00 08 00 14 a3 82 95 4e 4b e6 7b f1 17 84 c9 7c 82 92 c2 75 bf e3 ed 41 \
             80 28 00 04 c8 fb 0b 4c",
        );

        let msg = Message::decode(&raw).expect("valid RFC 5769 2.3 response");
        assert_eq!(msg.method, Method::Binding);
        assert_eq!(msg.class, Class::Success);
        assert_eq!(msg.software(), Some("test vector"));
        let expected_ip: Ipv6Addr = "2001:db8:1234:5678:11:2233:4455:6677"
            .parse()
            .expect("valid IPv6");
        assert_eq!(
            msg.xor_mapped_address(),
            Some(SocketAddr::from((expected_ip, 32853)))
        );
        assert_eq!(msg.fingerprint(), Some(0xc8fb_0b4c));
        assert!(Message::check_integrity(&raw, SHORT_TERM_KEY));
    }

    #[test]
    fn rfc5769_2_4_long_term_auth_request() {
        let raw = from_hex(
            "00 01 00 60 \
             21 12 a4 42 \
             78 ad 34 33 c6 ad 72 c0 29 da 41 2e \
             00 06 00 12 e3 83 9e e3 83 88 e3 83 aa e3 83 83 e3 82 af e3 82 b9 00 00 \
             00 15 00 1c 66 2f 2f 34 39 39 6b 39 35 34 64 36 4f 4c 33 34 6f 4c 39 46 53 54 76 79 36 34 73 41 \
             00 14 00 0b 65 78 61 6d 70 6c 65 2e 6f 72 67 00 \
             00 08 00 14 f6 70 24 65 6d d6 4a 3e 02 b8 e0 71 2e 85 c9 a2 8c a8 96 66",
        );

        let msg = Message::decode(&raw).expect("valid RFC 5769 2.4 request");
        assert_eq!(msg.method, Method::Binding);
        assert_eq!(msg.class, Class::Request);
        assert_eq!(msg.username(), Some("マトリックス"));
        assert_eq!(msg.nonce(), Some("f//499k954d6OL34oL9FSTvy64sA"));
        assert_eq!(msg.realm(), Some("example.org"));
        assert_eq!(
            msg.message_integrity(),
            Some(
                from_hex("f6 70 24 65 6d d6 4a 3e 02 b8 e0 71 2e 85 c9 a2 8c a8 96 66")
                    .try_into()
                    .unwrap()
            )
        );
        assert_eq!(msg.fingerprint(), None);

        let key = long_term_key("マトリックス", "example.org", "TheMatrIX");
        assert!(Message::check_integrity(&raw, &key));
    }

    #[test]
    fn round_trip_each_attribute_and_xor_addresses() {
        let tx = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let v4 = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 42), 5000));
        let v6 = SocketAddr::from(("2001:db8::abcd:1234".parse::<Ipv6Addr>().unwrap(), 60000));

        let mut msg = Message::new(Method::Allocate, Class::Request, tx);
        msg.attributes = vec![
            Attribute::MappedAddress(v4),
            Attribute::XorMappedAddress(v6),
            Attribute::XorPeerAddress(v4),
            Attribute::XorRelayedAddress(v6),
            Attribute::Username("alice".to_owned()),
            Attribute::Realm("example.org".to_owned()),
            Attribute::Nonce("nonce-1".to_owned()),
            Attribute::ErrorCode {
                code: 438,
                reason: "Stale Nonce".to_owned(),
            },
            Attribute::Lifetime(600),
            Attribute::RequestedTransport(17),
            Attribute::ChannelNumber(0x4001),
            Attribute::Data(vec![1, 2, 3]),
            Attribute::Software("roku-vision".to_owned()),
            Attribute::MessageIntegrity([0xAA; 20]),
            Attribute::Fingerprint(0x1122_3344),
            Attribute::Unknown {
                kind: 0x9999,
                value: vec![0xDE, 0xAD],
            },
        ];

        let key = long_term_key("alice", "example.org", "pass");
        let encoded = msg.encode(Some(&key));
        assert!(Message::check_integrity(&encoded, &key));

        let decoded = Message::decode(&encoded).expect("decoded message");
        assert_eq!(decoded.method, Method::Allocate);
        assert_eq!(decoded.class, Class::Request);
        assert_eq!(decoded.transaction, tx);
        assert_eq!(decoded.mapped_address(), Some(v4));
        assert_eq!(decoded.xor_mapped_address(), Some(v6));
        assert_eq!(decoded.xor_peer_address(), Some(v4));
        assert_eq!(decoded.xor_relayed_address(), Some(v6));
        assert_eq!(decoded.username(), Some("alice"));
        assert_eq!(decoded.realm(), Some("example.org"));
        assert_eq!(decoded.nonce(), Some("nonce-1"));
        assert_eq!(decoded.error_code(), Some((438, "Stale Nonce")));
        assert_eq!(decoded.lifetime(), Some(600));
        assert_eq!(decoded.requested_transport(), Some(17));
        assert_eq!(decoded.channel_number(), Some(0x4001));
        assert_eq!(decoded.data(), Some([1u8, 2, 3].as_slice()));
        assert_eq!(decoded.software(), Some("roku-vision"));
        assert_ne!(decoded.message_integrity(), Some([0xAA; 20]));
        assert_ne!(decoded.fingerprint(), Some(0x1122_3344));
        assert!(decoded.attributes.contains(&Attribute::Unknown {
            kind: 0x9999,
            value: vec![0xDE, 0xAD],
        }));

        let expected_fp = crc32fast::hash(&encoded[..encoded.len() - 8]) ^ FINGERPRINT_XOR;
        assert_eq!(decoded.fingerprint(), Some(expected_fp));
    }

    #[test]
    fn username_padding_for_lengths_one_to_four() {
        let tx = [0x42; 12];
        for len in 1..=4 {
            let name = "a".repeat(len);
            let mut msg = Message::new(Method::Binding, Class::Request, tx);
            msg.attributes.push(Attribute::Username(name.clone()));
            let encoded = msg.encode(None);
            // Header (20) + USERNAME header (4) + padded value (4) + FINGERPRINT (8)
            assert_eq!(encoded.len(), HEADER_LEN + ATTR_HEADER_LEN + 4 + 8);
            assert_eq!(u16::from_be_bytes([encoded[22], encoded[23]]) as usize, len);
            let pad_bytes = &encoded[24 + len..28];
            assert!(pad_bytes.iter().all(|byte| *byte == 0));

            let decoded = Message::decode(&encoded).expect("decoded padded username");
            assert_eq!(decoded.username(), Some(name.as_str()));
        }
    }

    #[test]
    fn decode_rejects_bad_length_and_bad_cookie_and_bad_fingerprint() {
        let mut msg = Message::new(Method::Binding, Class::Request, [0; 12]);
        msg.attributes.push(Attribute::Lifetime(10));
        let valid = msg.encode(None);

        let mut not_mult4 = valid.clone();
        not_mult4[3] += 1;
        assert!(Message::decode(&not_mult4).is_err());

        let mut mismatch = valid.clone();
        mismatch[3] -= 4;
        assert!(Message::decode(&mismatch).is_err());

        let mut bad_cookie = valid.clone();
        bad_cookie[4] ^= 0xFF;
        assert!(Message::decode(&bad_cookie).is_err());

        let mut bad_fp = valid.clone();
        *bad_fp.last_mut().unwrap() ^= 0x01;
        assert!(Message::decode(&bad_fp).is_err());
    }

    #[test]
    fn check_integrity_fails_when_one_byte_changes() {
        let mut msg = Message::new(Method::Refresh, Class::Request, [7; 12]);
        msg.attributes.push(Attribute::Lifetime(600));
        let key = b"test-key";
        let encoded = msg.encode(Some(key));
        assert!(Message::check_integrity(&encoded, key));

        let mut changed = encoded.clone();
        changed[24] ^= 0x01;
        assert!(!Message::check_integrity(&changed, key));
    }

    #[test]
    fn decode_ignores_attributes_after_message_integrity_except_fingerprint() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0x0001u16.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes());
        buf.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        buf.extend_from_slice(&[9; 12]);

        // MESSAGE-INTEGRITY (24 bytes)
        buf.extend_from_slice(&ATTR_MESSAGE_INTEGRITY.to_be_bytes());
        buf.extend_from_slice(&20u16.to_be_bytes());
        buf.extend_from_slice(&[0x55; 20]);

        // LIFETIME after MESSAGE-INTEGRITY (8 bytes) - must be ignored.
        buf.extend_from_slice(&0x000Du16.to_be_bytes());
        buf.extend_from_slice(&4u16.to_be_bytes());
        buf.extend_from_slice(&999u32.to_be_bytes());

        // Valid FINGERPRINT (8 bytes) - must be kept.
        let total_body = (buf.len() - HEADER_LEN + 8) as u16;
        buf[2..4].copy_from_slice(&total_body.to_be_bytes());
        let fp = crc32fast::hash(&buf) ^ FINGERPRINT_XOR;
        buf.extend_from_slice(&0x8028u16.to_be_bytes());
        buf.extend_from_slice(&4u16.to_be_bytes());
        buf.extend_from_slice(&fp.to_be_bytes());

        let decoded = Message::decode(&buf).expect("decoded message");
        assert_eq!(decoded.lifetime(), None);
        assert_eq!(decoded.message_integrity(), Some([0x55; 20]));
        assert_eq!(decoded.fingerprint(), Some(fp));
    }

    #[test]
    fn channel_data_encode_decode_and_errors() {
        let unpadded = ChannelData::encode(0x4000, b"abc", false);
        assert_eq!(unpadded.len(), 7);
        let decoded = ChannelData::decode(&unpadded).expect("unpadded decode");
        assert_eq!(decoded.channel, 0x4000);
        assert_eq!(decoded.data, b"abc");

        let padded = ChannelData::encode(0x4FFF, b"abc", true);
        assert_eq!(padded.len(), 8);
        assert_eq!(padded[7], 0);
        let decoded = ChannelData::decode(&padded).expect("padded decode");
        assert_eq!(decoded.channel, 0x4FFF);
        assert_eq!(decoded.data, b"abc");

        let low = ChannelData::encode(0x3FFF, b"a", false);
        assert!(ChannelData::decode(&low).is_err());

        let high = ChannelData::encode(0x5000, b"a", false);
        assert!(ChannelData::decode(&high).is_err());

        assert!(ChannelData::decode(&[0x40, 0x00, 0x00]).is_err());
        assert!(ChannelData::decode(&[0x40, 0x00, 0x00, 0x05, 1, 2]).is_err());
    }

    #[test]
    fn stream_framer_handles_splits_batches_padding_and_errors() {
        let msg = Message::new(Method::Binding, Class::Request, [3; 12]).encode(None);
        let mut framer = StreamFramer::new();
        framer.push(&msg[..10]);
        assert_eq!(framer.next_frame().unwrap(), None);
        framer.push(&msg[10..]);
        assert_eq!(framer.next_frame().unwrap(), Some(msg.clone()));
        assert_eq!(framer.next_frame().unwrap(), None);

        let cd_padded = ChannelData::encode(0x4001, b"hi!", true);
        assert_eq!(cd_padded.len(), 8);
        let mut batch = msg.clone();
        batch.extend_from_slice(&cd_padded);
        framer.push(&batch);
        assert_eq!(framer.next_frame().unwrap(), Some(msg));
        assert_eq!(
            framer.next_frame().unwrap(),
            Some(ChannelData::encode(0x4001, b"hi!", false))
        );
        assert_eq!(framer.next_frame().unwrap(), None);

        let mut bad_prefix = StreamFramer::new();
        bad_prefix.push(&[0x80, 0x00, 0x00, 0x00]);
        assert!(bad_prefix.next_frame().is_err());

        let mut too_large = StreamFramer::new();
        // 20 + 65532 = 65552 > 65536
        too_large.push(&[0x00, 0x01, 0xFF, 0xFC]);
        assert!(too_large.next_frame().is_err());

        let mut too_large_cd = StreamFramer::new();
        // 4 + 65533 + 3 = 65540 > 65536
        too_large_cd.push(&[0x40, 0x00, 0xFF, 0xFD]);
        assert!(too_large_cd.next_frame().is_err());
    }

    #[test]
    fn is_stun_classifies_packet_types() {
        let stun_msg = Message::new(Method::Binding, Class::Request, [0; 12]).encode(None);
        assert!(is_stun(&stun_msg));

        let cd = ChannelData::encode(0x4000, &[0; 20], false);
        assert!(!is_stun(&cd));

        let mut rtp = [0u8; 24];
        rtp[0] = 0x80;
        assert!(!is_stun(&rtp));

        let mut dtls = [0u8; 24];
        dtls[0] = 0x16;
        assert!(!is_stun(&dtls));
    }
}
