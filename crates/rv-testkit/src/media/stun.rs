//! Small server-side STUN and TURN wire codec for [`super::TurnStandIn`].

use std::fmt;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};

use hmac::{Hmac, KeyInit as _, Mac as _};
use md5::{Digest as _, Md5};
use sha1::Sha1;
use tokio::io::{AsyncRead, AsyncReadExt as _};

/// The STUN magic cookie from RFC 8489 section 5.
pub const MAGIC_COOKIE: u32 = 0x2112_a442;
/// The protocol number for UDP in `REQUESTED-TRANSPORT`.
pub const TRANSPORT_UDP: u8 = 17;
/// The 12-byte STUN transaction identifier.
pub type TransactionId = [u8; 12];

const HEADER_LEN: usize = 20;
const FINGERPRINT_XOR: u32 = 0x5354_554e;
const MAX_FRAME_BYTES: usize = 65_536;

const ATTR_USERNAME: u16 = 0x0006;
const ATTR_MESSAGE_INTEGRITY: u16 = 0x0008;
const ATTR_ERROR_CODE: u16 = 0x0009;
const ATTR_CHANNEL_NUMBER: u16 = 0x000c;
const ATTR_LIFETIME: u16 = 0x000d;
const ATTR_XOR_PEER_ADDRESS: u16 = 0x0012;
const ATTR_DATA: u16 = 0x0013;
const ATTR_REALM: u16 = 0x0014;
const ATTR_NONCE: u16 = 0x0015;
const ATTR_XOR_RELAYED_ADDRESS: u16 = 0x0016;
const ATTR_REQUESTED_TRANSPORT: u16 = 0x0019;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
const ATTR_FINGERPRINT: u16 = 0x8028;

/// Error returned when a STUN message or ChannelData frame cannot decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StunError {
    message: &'static str,
}

impl StunError {
    const fn new(message: &'static str) -> Self {
        Self { message }
    }
}

impl fmt::Display for StunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for StunError {}

/// A STUN or TURN message method that the stand-in handles.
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
    const fn code(self) -> u16 {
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

    const fn from_code(code: u16) -> Option<Self> {
        match code {
            0x001 => Some(Self::Binding),
            0x003 => Some(Self::Allocate),
            0x004 => Some(Self::Refresh),
            0x006 => Some(Self::Send),
            0x007 => Some(Self::Data),
            0x008 => Some(Self::CreatePermission),
            0x009 => Some(Self::ChannelBind),
            _ => None,
        }
    }
}

/// A STUN message class.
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
    const fn bits(self) -> u16 {
        match self {
            Self::Request => 0x0000,
            Self::Indication => 0x0010,
            Self::Success => 0x0100,
            Self::Error => 0x0110,
        }
    }

    const fn from_type(msg_type: u16) -> Self {
        match msg_type & 0x0110 {
            0x0000 => Self::Request,
            0x0010 => Self::Indication,
            0x0100 => Self::Success,
            _ => Self::Error,
        }
    }
}

/// A decoded or outgoing STUN attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attribute {
    /// `USERNAME` (`0x0006`).
    Username(String),
    /// `MESSAGE-INTEGRITY` (`0x0008`).
    MessageIntegrity([u8; 20]),
    /// `ERROR-CODE` (`0x0009`).
    ErrorCode {
        /// The three-digit STUN error code.
        code: u16,
        /// The UTF-8 reason text.
        reason: String,
    },
    /// `CHANNEL-NUMBER` (`0x000c`).
    ChannelNumber(u16),
    /// `LIFETIME` (`0x000d`).
    Lifetime(u32),
    /// `XOR-PEER-ADDRESS` (`0x0012`), IPv4 only.
    XorPeerAddress(SocketAddrV4),
    /// `DATA` (`0x0013`).
    Data(Vec<u8>),
    /// `REALM` (`0x0014`).
    Realm(String),
    /// `NONCE` (`0x0015`).
    Nonce(String),
    /// `XOR-RELAYED-ADDRESS` (`0x0016`), IPv4 only.
    XorRelayedAddress(SocketAddrV4),
    /// `REQUESTED-TRANSPORT` (`0x0019`).
    RequestedTransport(u8),
    /// `XOR-MAPPED-ADDRESS` (`0x0020`), IPv4 only.
    XorMappedAddress(SocketAddrV4),
    /// `FINGERPRINT` (`0x8028`).
    Fingerprint(u32),
}

/// A STUN message header and its attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StunMessage {
    /// The message method.
    pub method: Method,
    /// The message class.
    pub class: Class,
    /// The 12-byte transaction identifier.
    pub transaction: TransactionId,
    /// The message attributes in wire order.
    pub attributes: Vec<Attribute>,
}

impl StunMessage {
    /// Create a new STUN message with no attributes.
    pub fn new(method: Method, class: Class, transaction: TransactionId) -> Self {
        Self {
            method,
            class,
            transaction,
            attributes: Vec::new(),
        }
    }

    /// Append an attribute and return the updated message.
    pub fn with(mut self, attr: Attribute) -> Self {
        self.attributes.push(attr);
        self
    }

    /// Return the first `USERNAME` value, if present.
    pub fn username(&self) -> Option<&str> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Username(value) => Some(value.as_str()),
            _ => None,
        })
    }

    /// Return the first `REALM` value, if present.
    pub fn realm(&self) -> Option<&str> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Realm(value) => Some(value.as_str()),
            _ => None,
        })
    }

    /// Return the first `NONCE` value, if present.
    pub fn nonce(&self) -> Option<&str> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Nonce(value) => Some(value.as_str()),
            _ => None,
        })
    }

    /// Return `true` when the message holds a `MESSAGE-INTEGRITY` attribute.
    pub fn has_message_integrity(&self) -> bool {
        self.attributes
            .iter()
            .any(|attr| matches!(attr, Attribute::MessageIntegrity(_)))
    }

    /// Return the first `ERROR-CODE` value and reason, if present.
    pub fn error_code(&self) -> Option<(u16, &str)> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::ErrorCode { code, reason } => Some((*code, reason.as_str())),
            _ => None,
        })
    }

    /// Return the first `LIFETIME` value, if present.
    pub fn lifetime(&self) -> Option<u32> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Lifetime(value) => Some(*value),
            _ => None,
        })
    }

    /// Return the first `REQUESTED-TRANSPORT` protocol number, if present.
    pub fn requested_transport(&self) -> Option<u8> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::RequestedTransport(value) => Some(*value),
            _ => None,
        })
    }

    /// Return the first `CHANNEL-NUMBER` value, if present.
    pub fn channel_number(&self) -> Option<u16> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::ChannelNumber(value) => Some(*value),
            _ => None,
        })
    }

    /// Return the first `XOR-PEER-ADDRESS` value, if present.
    pub fn xor_peer_address(&self) -> Option<SocketAddrV4> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::XorPeerAddress(addr) => Some(*addr),
            _ => None,
        })
    }

    /// Return all `XOR-PEER-ADDRESS` values in wire order.
    pub fn xor_peer_addresses(&self) -> Vec<SocketAddrV4> {
        self.attributes
            .iter()
            .filter_map(|attr| match attr {
                Attribute::XorPeerAddress(addr) => Some(*addr),
                _ => None,
            })
            .collect()
    }

    /// Return the first `XOR-RELAYED-ADDRESS` value, if present.
    pub fn xor_relayed_address(&self) -> Option<SocketAddrV4> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::XorRelayedAddress(addr) => Some(*addr),
            _ => None,
        })
    }

    /// Return the first `XOR-MAPPED-ADDRESS` value, if present.
    pub fn xor_mapped_address(&self) -> Option<SocketAddrV4> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::XorMappedAddress(addr) => Some(*addr),
            _ => None,
        })
    }

    /// Return the first `DATA` slice, if present.
    pub fn data(&self) -> Option<&[u8]> {
        self.attributes.iter().find_map(|attr| match attr {
            Attribute::Data(bytes) => Some(bytes.as_slice()),
            _ => None,
        })
    }

    /// Encode the message. When `key` is `Some`, add `MESSAGE-INTEGRITY`. Then add `FINGERPRINT`.
    pub fn encode(&self, key: Option<&[u8]>) -> Vec<u8> {
        let mut buf = Vec::with_capacity(HEADER_LEN + 64);
        let msg_type = encode_msg_type(self.method, self.class);
        buf.extend_from_slice(&msg_type.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes());
        buf.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        buf.extend_from_slice(&self.transaction);

        for attr in &self.attributes {
            match attr {
                Attribute::Username(s) => write_attr(&mut buf, ATTR_USERNAME, s.as_bytes()),
                Attribute::Realm(s) => write_attr(&mut buf, ATTR_REALM, s.as_bytes()),
                Attribute::Nonce(s) => write_attr(&mut buf, ATTR_NONCE, s.as_bytes()),
                Attribute::ErrorCode { code, reason } => {
                    let class = (code / 100) as u8;
                    let number = (code % 100) as u8;
                    let mut value = Vec::with_capacity(4 + reason.len());
                    value.extend_from_slice(&[0, 0, class & 0x07, number]);
                    value.extend_from_slice(reason.as_bytes());
                    write_attr(&mut buf, ATTR_ERROR_CODE, &value);
                }
                Attribute::ChannelNumber(ch) => {
                    let mut value = [0u8; 4];
                    value[..2].copy_from_slice(&ch.to_be_bytes());
                    write_attr(&mut buf, ATTR_CHANNEL_NUMBER, &value);
                }
                Attribute::Lifetime(secs) => {
                    write_attr(&mut buf, ATTR_LIFETIME, &secs.to_be_bytes());
                }
                Attribute::XorPeerAddress(addr) => {
                    write_attr(&mut buf, ATTR_XOR_PEER_ADDRESS, &encode_xor_v4(*addr));
                }
                Attribute::XorRelayedAddress(addr) => {
                    write_attr(&mut buf, ATTR_XOR_RELAYED_ADDRESS, &encode_xor_v4(*addr));
                }
                Attribute::XorMappedAddress(addr) => {
                    write_attr(&mut buf, ATTR_XOR_MAPPED_ADDRESS, &encode_xor_v4(*addr));
                }
                Attribute::Data(bytes) => write_attr(&mut buf, ATTR_DATA, bytes),
                Attribute::RequestedTransport(proto) => {
                    write_attr(&mut buf, ATTR_REQUESTED_TRANSPORT, &[*proto, 0, 0, 0]);
                }
                Attribute::MessageIntegrity(_) | Attribute::Fingerprint(_) => {}
            }
        }

        if let Some(key) = key {
            let len_with_mi = u16::try_from((buf.len() - HEADER_LEN) + 24)
                .expect("STUN message length fits in u16");
            buf[2..4].copy_from_slice(&len_with_mi.to_be_bytes());
            let mut mac = Hmac::<Sha1>::new_from_slice(key).expect("HMAC accepts any key size");
            mac.update(&buf);
            let tag = mac.finalize().into_bytes();
            write_attr(&mut buf, ATTR_MESSAGE_INTEGRITY, &tag);
        }

        let len_with_fp =
            u16::try_from((buf.len() - HEADER_LEN) + 8).expect("STUN message length fits in u16");
        buf[2..4].copy_from_slice(&len_with_fp.to_be_bytes());
        let fp = crc32fast::hash(&buf) ^ FINGERPRINT_XOR;
        write_attr(&mut buf, ATTR_FINGERPRINT, &fp.to_be_bytes());
        buf
    }

    /// Decode one complete STUN message from `bytes`.
    pub fn decode(bytes: &[u8]) -> Result<Self, StunError> {
        if bytes.len() < HEADER_LEN {
            return Err(StunError::new("STUN message is shorter than 20 bytes"));
        }
        if bytes[0] & 0xc0 != 0 {
            return Err(StunError::new("STUN top two bits are not zero"));
        }
        let cookie = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if cookie != MAGIC_COOKIE {
            return Err(StunError::new("STUN magic cookie mismatch"));
        }
        let body_len = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
        if !body_len.is_multiple_of(4) || HEADER_LEN + body_len != bytes.len() {
            return Err(StunError::new("STUN message length is not valid"));
        }

        let msg_type = u16::from_be_bytes([bytes[0], bytes[1]]);
        let method_code =
            (msg_type & 0x000f) | ((msg_type & 0x00e0) >> 1) | ((msg_type & 0x3e00) >> 2);
        let method =
            Method::from_code(method_code).ok_or_else(|| StunError::new("unknown STUN method"))?;
        let class = Class::from_type(msg_type);
        let mut transaction = [0u8; 12];
        transaction.copy_from_slice(&bytes[8..20]);

        let mut attributes = Vec::new();
        let mut pos = HEADER_LEN;
        let mut saw_integrity = false;

        while pos < bytes.len() {
            if pos + 4 > bytes.len() {
                return Err(StunError::new("truncated STUN attribute header"));
            }
            let attr_type = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]);
            let attr_len = usize::from(u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]));
            let padded_len = (attr_len + 3) & !3;
            let value_start = pos + 4;
            let next_pos = value_start + padded_len;
            if next_pos > bytes.len() {
                return Err(StunError::new("truncated STUN attribute value"));
            }
            let value = &bytes[value_start..value_start + attr_len];
            pos = next_pos;

            if saw_integrity && attr_type != ATTR_FINGERPRINT {
                continue;
            }

            let parsed = match attr_type {
                ATTR_USERNAME => Some(Attribute::Username(decode_utf8(value)?)),
                ATTR_REALM => Some(Attribute::Realm(decode_utf8(value)?)),
                ATTR_NONCE => Some(Attribute::Nonce(decode_utf8(value)?)),
                ATTR_MESSAGE_INTEGRITY => {
                    let tag: [u8; 20] = value
                        .try_into()
                        .map_err(|_| StunError::new("bad MESSAGE-INTEGRITY length"))?;
                    saw_integrity = true;
                    Some(Attribute::MessageIntegrity(tag))
                }
                ATTR_ERROR_CODE => {
                    if value.len() < 4 {
                        return Err(StunError::new("bad ERROR-CODE length"));
                    }
                    let class_digit = u16::from(value[2] & 0x07);
                    let number = u16::from(value[3]);
                    let reason = decode_utf8(&value[4..])?;
                    Some(Attribute::ErrorCode {
                        code: class_digit * 100 + number,
                        reason,
                    })
                }
                ATTR_CHANNEL_NUMBER => {
                    if value.len() != 4 {
                        return Err(StunError::new("bad CHANNEL-NUMBER length"));
                    }
                    Some(Attribute::ChannelNumber(u16::from_be_bytes([
                        value[0], value[1],
                    ])))
                }
                ATTR_LIFETIME => {
                    let raw: [u8; 4] = value
                        .try_into()
                        .map_err(|_| StunError::new("bad LIFETIME length"))?;
                    Some(Attribute::Lifetime(u32::from_be_bytes(raw)))
                }
                ATTR_XOR_PEER_ADDRESS => Some(Attribute::XorPeerAddress(decode_xor_v4(value)?)),
                ATTR_XOR_RELAYED_ADDRESS => {
                    Some(Attribute::XorRelayedAddress(decode_xor_v4(value)?))
                }
                ATTR_XOR_MAPPED_ADDRESS => Some(Attribute::XorMappedAddress(decode_xor_v4(value)?)),
                ATTR_DATA => Some(Attribute::Data(value.to_vec())),
                ATTR_REQUESTED_TRANSPORT => {
                    if value.len() != 4 {
                        return Err(StunError::new("bad REQUESTED-TRANSPORT length"));
                    }
                    Some(Attribute::RequestedTransport(value[0]))
                }
                ATTR_FINGERPRINT => {
                    let raw: [u8; 4] = value
                        .try_into()
                        .map_err(|_| StunError::new("bad FINGERPRINT length"))?;
                    Some(Attribute::Fingerprint(u32::from_be_bytes(raw)))
                }
                _ => None,
            };

            if let Some(attr) = parsed {
                attributes.push(attr);
            }
        }

        Ok(Self {
            method,
            class,
            transaction,
            attributes,
        })
    }
}

/// Compute the RFC 8489 long-term credential key: `MD5(username:realm:password)`.
pub fn long_term_key(username: &str, realm: &str, password: &str) -> [u8; 16] {
    let mut hasher = Md5::new();
    hasher.update(username.as_bytes());
    hasher.update(b":");
    hasher.update(realm.as_bytes());
    hasher.update(b":");
    hasher.update(password.as_bytes());
    hasher.finalize().into()
}

/// Return `true` when `bytes` starts with `0b00` and holds the STUN magic cookie.
pub fn is_stun(bytes: &[u8]) -> bool {
    bytes.len() >= HEADER_LEN
        && (bytes[0] & 0xc0) == 0
        && u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) == MAGIC_COOKIE
}

/// Return `true` when `bytes` holds a valid `MESSAGE-INTEGRITY` HMAC-SHA1 for `key`.
pub fn check_integrity(bytes: &[u8], key: &[u8]) -> bool {
    if !is_stun(bytes) {
        return false;
    }
    let body_len = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
    if !body_len.is_multiple_of(4) || HEADER_LEN + body_len != bytes.len() {
        return false;
    }

    let mut pos = HEADER_LEN;
    while pos + 4 <= bytes.len() {
        let attr_type = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]);
        let attr_len = usize::from(u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]));
        let padded_len = (attr_len + 3) & !3;
        if pos + 4 + padded_len > bytes.len() {
            return false;
        }
        if attr_type == ATTR_MESSAGE_INTEGRITY {
            if attr_len != 20 {
                return false;
            }
            let Ok(len_with_mi) = u16::try_from((pos - HEADER_LEN) + 24) else {
                return false;
            };
            let mut header = [0u8; HEADER_LEN];
            header.copy_from_slice(&bytes[..HEADER_LEN]);
            header[2..4].copy_from_slice(&len_with_mi.to_be_bytes());

            let Ok(mut mac) = Hmac::<Sha1>::new_from_slice(key) else {
                return false;
            };
            mac.update(&header);
            mac.update(&bytes[HEADER_LEN..pos]);
            return mac.verify_slice(&bytes[pos + 4..pos + 24]).is_ok();
        }
        pos += 4 + padded_len;
    }
    false
}

/// Encode one TURN ChannelData frame. Set `pad` to `true` on TCP and TLS streams.
pub fn encode_channel_data(channel: u16, data: &[u8], pad: bool) -> Vec<u8> {
    let data_len = u16::try_from(data.len()).expect("ChannelData length fits in u16");
    let padded_len = if pad {
        (data.len() + 3) & !3
    } else {
        data.len()
    };
    let mut out = Vec::with_capacity(4 + padded_len);
    out.extend_from_slice(&channel.to_be_bytes());
    out.extend_from_slice(&data_len.to_be_bytes());
    out.extend_from_slice(data);
    out.resize(4 + padded_len, 0);
    out
}

/// Decode one TURN ChannelData frame and return `(channel, payload)`.
pub fn decode_channel_data(bytes: &[u8]) -> Result<(u16, &[u8]), StunError> {
    if bytes.len() < 4 {
        return Err(StunError::new("ChannelData frame is shorter than 4 bytes"));
    }
    if bytes[0] & 0xc0 != 0x40 {
        return Err(StunError::new("ChannelData top two bits are not 01"));
    }
    let channel = u16::from_be_bytes([bytes[0], bytes[1]]);
    let len = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
    if bytes.len() < 4 + len {
        return Err(StunError::new("ChannelData frame is truncated"));
    }
    Ok((channel, &bytes[4..4 + len]))
}

/// Read one STUN or ChannelData frame from a stream (RFC 8656 section 12.5).
///
/// The function removes TCP padding from ChannelData frames. It returns `Ok(None)` on
/// a clean end of stream between frames.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut head = [0u8; 4];
    if reader.read(&mut head[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut head[1..]).await?;

    let prefix = head[0] & 0xc0;
    let length = usize::from(u16::from_be_bytes([head[2], head[3]]));
    match prefix {
        0x00 => {
            if !length.is_multiple_of(4) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "STUN length is not a multiple of 4",
                ));
            }
            let total = HEADER_LEN + length;
            if total > MAX_FRAME_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "STUN frame exceeds 64 KiB",
                ));
            }
            let mut buf = vec![0u8; total];
            buf[..4].copy_from_slice(&head);
            reader.read_exact(&mut buf[4..]).await?;
            Ok(Some(buf))
        }
        0x40 => {
            let padded_len = (length + 3) & !3;
            let total = 4 + padded_len;
            if total > MAX_FRAME_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "ChannelData frame exceeds 64 KiB",
                ));
            }
            let mut buf = vec![0u8; total];
            buf[..4].copy_from_slice(&head);
            reader.read_exact(&mut buf[4..]).await?;
            buf.truncate(4 + length);
            Ok(Some(buf))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown TURN stream frame prefix",
        )),
    }
}

const fn encode_msg_type(method: Method, class: Class) -> u16 {
    let m = method.code();
    let method_bits = (m & 0x000f) | ((m & 0x0070) << 1) | ((m & 0x0f80) << 2);
    method_bits | class.bits()
}

fn write_attr(buf: &mut Vec<u8>, kind: u16, value: &[u8]) {
    let len = u16::try_from(value.len()).expect("STUN attribute length fits in u16");
    buf.extend_from_slice(&kind.to_be_bytes());
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(value);
    let pad = (4 - (value.len() % 4)) % 4;
    buf.extend(std::iter::repeat_n(0u8, pad));
}

fn decode_utf8(bytes: &[u8]) -> Result<String, StunError> {
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| StunError::new("STUN attribute is not valid UTF-8"))
}

fn encode_xor_v4(addr: SocketAddrV4) -> [u8; 8] {
    let xport = (addr.port() ^ ((MAGIC_COOKIE >> 16) as u16)).to_be_bytes();
    let xip = (u32::from(*addr.ip()) ^ MAGIC_COOKIE).to_be_bytes();
    [0, 1, xport[0], xport[1], xip[0], xip[1], xip[2], xip[3]]
}

fn decode_xor_v4(value: &[u8]) -> Result<SocketAddrV4, StunError> {
    if value.len() != 8 || value[1] != 1 {
        return Err(StunError::new("expected an IPv4 XOR address"));
    }
    let port = u16::from_be_bytes([value[2], value[3]]) ^ ((MAGIC_COOKIE >> 16) as u16);
    let ip_bits = u32::from_be_bytes([value[4], value[5], value[6], value[7]]) ^ MAGIC_COOKIE;
    Ok(SocketAddrV4::new(Ipv4Addr::from(ip_bits), port))
}
