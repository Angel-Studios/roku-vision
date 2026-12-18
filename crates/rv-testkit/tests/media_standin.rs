//! Integration tests for synthetic clips, H.264 packetization, and `TurnStandIn`.
#![forbid(unsafe_code)]

use std::net::{SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use rv_testkit::media::stun::{
    Attribute, Class, Method, StunMessage, TRANSPORT_UDP, check_integrity, decode_channel_data,
    encode_channel_data, long_term_key, read_frame,
};
use rv_testkit::media::{
    DropRule, ReplayKind, SyntheticSpec, TurnStandIn, TurnStandInConfig, packetize_h264,
    synthetic_clip, synthetic_sps,
};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

const TEST_TIMEOUT: Duration = Duration::from_secs(10);

fn parse_stap_a(payload: &[u8]) -> Vec<Vec<u8>> {
    assert_eq!(payload[0] & 0x1f, 24, "expected STAP-A NAL header");
    let mut nals = Vec::new();
    let mut pos = 1;
    while pos < payload.len() {
        let len = usize::from(u16::from_be_bytes([payload[pos], payload[pos + 1]]));
        pos += 2;
        nals.push(payload[pos..pos + len].to_vec());
        pos += len;
    }
    assert_eq!(pos, payload.len());
    nals
}

fn contains_start_code(bytes: &[u8]) -> bool {
    bytes
        .windows(3)
        .any(|w| w == [0, 0, 0] || w == [0, 0, 1] || w == [0, 0, 2])
}

#[test]
fn synthetic_clip_default_spec() {
    let packets = synthetic_clip(&SyntheticSpec::default());
    assert!(!packets.is_empty());

    // Offsets must be sorted, with video before audio at an equal offset.
    for pair in packets.windows(2) {
        let a = &pair[0];
        let b = &pair[1];
        assert!(a.offset <= b.offset);
        if a.offset == b.offset {
            assert!(!(a.kind == ReplayKind::Audio && b.kind == ReplayKind::Video));
        }
    }

    let video: Vec<_> = packets
        .iter()
        .filter(|p| p.kind == ReplayKind::Video)
        .collect();
    let audio: Vec<_> = packets
        .iter()
        .filter(|p| p.kind == ReplayKind::Audio)
        .collect();

    assert_eq!(audio.len(), 250);
    assert_eq!(video[0].seq, 65_500);
    assert_eq!(video[0].timestamp, u32::MAX - 6_000);
    assert_eq!(audio[0].seq, 65_520);
    assert_eq!(audio[0].timestamp, u32::MAX - 1_920);

    // Verify 16-bit sequence wrap and 32-bit timestamp wrap.
    assert!(video.iter().any(|p| p.seq == 65_535));
    assert!(video.iter().any(|p| p.seq == 0));
    assert!(audio.iter().any(|p| p.seq == 65_535));
    assert!(audio.iter().any(|p| p.seq == 0));

    for (i, pkt) in audio.iter().enumerate() {
        assert_eq!(pkt.seq, 65_520u16.wrapping_add(i as u16));
        assert_eq!(
            pkt.timestamp,
            (u32::MAX - 1_920).wrapping_add((i as u32).wrapping_mul(960))
        );
        assert_eq!(pkt.offset, Duration::from_millis((i as u64) * 20));
        assert!((3..=80).contains(&pkt.payload.len()));
        assert_eq!(pkt.payload[0], 0xfc);
    }

    // Group video packets into access units by marker bit.
    let mut units: Vec<Vec<&_>> = Vec::new();
    let mut current = Vec::new();
    for (i, pkt) in video.iter().enumerate() {
        assert_eq!(pkt.seq, 65_500u16.wrapping_add(i as u16));
        assert!(pkt.payload.len() <= 1200);
        current.push(*pkt);
        if pkt.marker {
            units.push(current);
            current = Vec::new();
        }
    }
    assert!(current.is_empty(), "last video packet must carry marker");
    assert_eq!(units.len(), 150);

    let mut keyframes = 0usize;
    let mut saw_fu_a = false;
    for (unit_idx, unit) in units.iter().enumerate() {
        let expected_offset = Duration::from_millis((unit_idx as u64) * 1000 / 30);
        let expected_ts = (u32::MAX - 6_000).wrapping_add((unit_idx as u32).wrapping_mul(3_000));
        for (pkt_idx, pkt) in unit.iter().enumerate() {
            assert_eq!(pkt.offset, expected_offset);
            assert_eq!(pkt.timestamp, expected_ts);
            assert_eq!(pkt.marker, pkt_idx + 1 == unit.len());
        }

        let is_keyframe = unit_idx % 30 == 0;
        if is_keyframe {
            keyframes += 1;
            let stap_nals = parse_stap_a(&unit[0].payload);
            let types: Vec<u8> = stap_nals.iter().map(|n| n[0] & 0x1f).collect();
            assert_eq!(types, vec![9, 7, 8, 7, 8]);
        } else {
            assert_eq!(unit[0].payload[0] & 0x1f, 9);
        }

        // Check FU-A start and end bits and verify no start codes inside slices.
        let mut in_fu = false;
        let mut fu_buf = Vec::new();
        let mut slice_bytes = 0usize;
        for pkt in &unit[1..] {
            let nal_type = pkt.payload[0] & 0x1f;
            if nal_type == 28 {
                saw_fu_a = true;
                let fu_header = pkt.payload[1];
                let start = fu_header & 0x80 != 0;
                let end = fu_header & 0x40 != 0;
                if start {
                    assert!(!in_fu);
                    in_fu = true;
                    fu_buf.clear();
                    fu_buf.push((pkt.payload[0] & 0xe0) | (fu_header & 0x1f));
                } else {
                    assert!(in_fu);
                }
                fu_buf.extend_from_slice(&pkt.payload[2..]);
                if end {
                    in_fu = false;
                    assert!(!contains_start_code(&fu_buf));
                    slice_bytes += fu_buf.len();
                }
            } else {
                assert!(!in_fu);
                assert!(!contains_start_code(&pkt.payload));
                slice_bytes += pkt.payload.len();
            }
        }
        assert!(!in_fu);
        let expected_bytes = if is_keyframe { 20_000 } else { 2_500 };
        assert_eq!(slice_bytes, expected_bytes);
    }
    assert_eq!(keyframes, 5);
    assert!(saw_fu_a);
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bit(&mut self) -> u32 {
        let byte = self.data[self.bit_pos / 8];
        let shift = 7 - (self.bit_pos % 8);
        self.bit_pos += 1;
        u32::from((byte >> shift) & 1)
    }

    fn read_bits(&mut self, count: usize) -> u32 {
        let mut value = 0u32;
        for _ in 0..count {
            value = (value << 1) | self.read_bit();
        }
        value
    }

    fn read_ue(&mut self) -> u32 {
        let mut zeros = 0usize;
        while self.read_bit() == 0 {
            zeros += 1;
        }
        if zeros == 0 {
            return 0;
        }
        let suffix = self.read_bits(zeros);
        ((1u32 << zeros) - 1) + suffix
    }
}

fn remove_emulation_prevention(nal_body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal_body.len());
    let mut zeros = 0u8;
    for &byte in nal_body {
        if zeros == 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        out.push(byte);
        if byte == 0 {
            zeros = zeros.saturating_add(1);
        } else {
            zeros = 0;
        }
    }
    out
}

#[test]
fn synthetic_sps_decodes_to_1920x1080() {
    let sps = synthetic_sps();
    assert_eq!(sps[0], 0x67);
    assert!(!contains_start_code(&sps));

    let rbsp = remove_emulation_prevention(&sps[1..]);
    let mut reader = BitReader::new(&rbsp);
    assert_eq!(reader.read_bits(8), 66); // profile_idc
    assert_eq!(reader.read_bits(8), 0xc0); // constraint flags
    assert_eq!(reader.read_bits(8), 40); // level_idc
    let _sps_id = reader.read_ue();
    let _log2_max_frame_num = reader.read_ue();
    let poc_type = reader.read_ue();
    assert_eq!(poc_type, 0);
    let _log2_max_poc = reader.read_ue();
    let _max_num_ref_frames = reader.read_ue();
    let _gaps = reader.read_bit();
    let width_mbs = reader.read_ue() + 1;
    let height_map_units = reader.read_ue() + 1;
    let frame_mbs_only = reader.read_bit();
    assert_eq!(frame_mbs_only, 1);
    let _direct_8x8 = reader.read_bit();
    let cropping = reader.read_bit();
    assert_eq!(cropping, 1);
    let left = reader.read_ue();
    let right = reader.read_ue();
    let top = reader.read_ue();
    let bottom = reader.read_ue();

    let width = width_mbs * 16 - (left + right) * 2;
    let height = height_map_units * 16 - (top + bottom) * 2;
    assert_eq!((width, height), (1920, 1080));
}

#[test]
fn packetize_h264_boundaries() {
    let mtu = 100;

    // A slice of exactly MTU bytes stays one single NAL packet.
    let mut exact = vec![0x22u8; mtu];
    exact[0] = 0x65;
    let exact_pkts = packetize_h264(std::slice::from_ref(&exact), mtu);
    assert_eq!(exact_pkts.len(), 1);
    assert!(exact_pkts[0].0);
    assert_eq!(exact_pkts[0].1, exact);

    // A slice of MTU + 1 bytes splits into two FU-A packets.
    let mut over = vec![0x33u8; mtu + 1];
    over[0] = 0x65;
    over[1] = 0xaa;
    over[mtu] = 0xbb;
    let over_pkts = packetize_h264(std::slice::from_ref(&over), mtu);
    assert_eq!(over_pkts.len(), 2);
    assert!(!over_pkts[0].0);
    assert!(over_pkts[1].0);
    assert_eq!(over_pkts[0].1.len(), mtu);
    assert!(over_pkts[1].1.len() <= mtu);
    assert_eq!(over_pkts[0].1[0], 0x60 | 28);
    assert_eq!(over_pkts[0].1[1], 0x80 | 5);
    assert_eq!(over_pkts[1].1[0], 0x60 | 28);
    assert_eq!(over_pkts[1].1[1], 0x40 | 5);

    let mut rebuilt = vec![(over_pkts[0].1[0] & 0xe0) | (over_pkts[0].1[1] & 0x1f)];
    rebuilt.extend_from_slice(&over_pkts[0].1[2..]);
    rebuilt.extend_from_slice(&over_pkts[1].1[2..]);
    assert_eq!(rebuilt, over);

    // A unit with only small non-slice NAL units merges into one STAP-A with max F and NRI.
    let aud = vec![0x09, 0x10]; // NRI 0
    let sps = vec![0x67, 0x42, 0xc0, 0x28]; // NRI 3
    let pps = vec![0x28, 0xce, 0x38, 0x80]; // NRI 1
    let small_pkts = packetize_h264(&[aud.clone(), sps.clone(), pps.clone()], mtu);
    assert_eq!(small_pkts.len(), 1);
    assert!(small_pkts[0].0);
    assert_eq!(small_pkts[0].1[0], 0x60 | 24);
    assert_eq!(parse_stap_a(&small_pkts[0].1), vec![aud, sps, pps]);
}

fn udp_addr_from_url(url: &str) -> SocketAddrV4 {
    let host_port = url.strip_prefix("turn:").expect("turn: prefix");
    host_port.parse().expect("valid IPv4 socket address")
}

fn tls_port_from_url(url: &str) -> u16 {
    let rest = url
        .strip_prefix("turns:localhost:")
        .and_then(|s| s.strip_suffix("?transport=tcp"))
        .expect("turns:localhost:<port>?transport=tcp");
    rest.parse().expect("valid TLS port")
}

async fn udp_exchange(sock: &UdpSocket, server: SocketAddrV4, req: &[u8]) -> Vec<u8> {
    sock.send_to(req, server).await.expect("send UDP request");
    let mut buf = vec![0u8; 4096];
    let (len, _) = sock.recv_from(&mut buf).await.expect("recv UDP answer");
    buf.truncate(len);
    buf
}

#[tokio::test]
async fn turn_udp_flow_and_stale_nonce() {
    timeout(TEST_TIMEOUT, async {
        let config = TurnStandInConfig::default();
        let key = long_term_key(&config.username, &config.realm, &config.password);
        let standin = TurnStandIn::start(config.clone()).await;
        let server = udp_addr_from_url(&standin.udp_url());
        assert_eq!(standin.username(), config.username);
        assert_eq!(standin.password(), config.password);

        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let SocketAddr::V4(client_addr) = client.local_addr().unwrap() else {
            panic!("expected IPv4 client address");
        };

        // Allocate without credentials -> 401 with REALM and NONCE.
        let req1 = StunMessage::new(Method::Allocate, Class::Request, [1; 12])
            .with(Attribute::RequestedTransport(TRANSPORT_UDP))
            .encode(None);
        let raw1 = udp_exchange(&client, server, &req1).await;
        let ans1 = StunMessage::decode(&raw1).unwrap();
        assert_eq!(ans1.class, Class::Error);
        assert_eq!(ans1.error_code().map(|(c, _)| c), Some(401));
        assert_eq!(ans1.realm(), Some(config.realm.as_str()));
        let _initial_nonce = ans1.nonce().expect("nonce in 401").to_owned();

        // Wrong nonce -> 438 with a new nonce.
        let req_stale = StunMessage::new(Method::Allocate, Class::Request, [2; 12])
            .with(Attribute::RequestedTransport(TRANSPORT_UDP))
            .with(Attribute::Username(config.username.clone()))
            .with(Attribute::Realm(config.realm.clone()))
            .with(Attribute::Nonce("wrong-nonce".to_owned()))
            .encode(Some(&key));
        let raw_stale = udp_exchange(&client, server, &req_stale).await;
        let ans_stale = StunMessage::decode(&raw_stale).unwrap();
        assert_eq!(ans_stale.class, Class::Error);
        assert_eq!(ans_stale.error_code().map(|(c, _)| c), Some(438));
        let nonce = ans_stale.nonce().expect("nonce in 438").to_owned();
        assert_ne!(nonce, "wrong-nonce");

        // Allocate with valid credentials -> relay address.
        let req2 = StunMessage::new(Method::Allocate, Class::Request, [3; 12])
            .with(Attribute::RequestedTransport(TRANSPORT_UDP))
            .with(Attribute::Username(config.username.clone()))
            .with(Attribute::Realm(config.realm.clone()))
            .with(Attribute::Nonce(nonce.clone()))
            .encode(Some(&key));
        let raw2 = udp_exchange(&client, server, &req2).await;
        assert!(check_integrity(&raw2, &key));
        let ans2 = StunMessage::decode(&raw2).unwrap();
        assert_eq!(ans2.class, Class::Success);
        let relay = ans2.xor_relayed_address().expect("relayed address");
        assert_eq!(ans2.xor_mapped_address(), Some(client_addr));
        assert_eq!(ans2.lifetime(), Some(600));

        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let SocketAddr::V4(peer_addr) = peer.local_addr().unwrap() else {
            panic!("expected IPv4 peer address");
        };

        // A packet from a peer with no permission does not come back.
        peer.send_to(b"blocked", relay).await.unwrap();
        let mut scratch = [0u8; 256];
        assert!(
            timeout(Duration::from_millis(150), client.recv_from(&mut scratch))
                .await
                .is_err()
        );

        // CreatePermission.
        let perm_req = StunMessage::new(Method::CreatePermission, Class::Request, [4; 12])
            .with(Attribute::XorPeerAddress(peer_addr))
            .with(Attribute::Username(config.username.clone()))
            .with(Attribute::Realm(config.realm.clone()))
            .with(Attribute::Nonce(nonce.clone()))
            .encode(Some(&key));
        let perm_raw = udp_exchange(&client, server, &perm_req).await;
        assert!(check_integrity(&perm_raw, &key));
        assert_eq!(
            StunMessage::decode(&perm_raw).unwrap().class,
            Class::Success
        );

        // Send indication reaches peer.
        let send_ind = StunMessage::new(Method::Send, Class::Indication, [5; 12])
            .with(Attribute::XorPeerAddress(peer_addr))
            .with(Attribute::Data(b"hello-peer".to_vec()))
            .encode(None);
        client.send_to(&send_ind, server).await.unwrap();
        let mut peer_buf = [0u8; 256];
        let (n, from) = peer.recv_from(&mut peer_buf).await.unwrap();
        assert_eq!(&peer_buf[..n], b"hello-peer");
        assert_eq!(from, SocketAddr::V4(relay));

        // Packet from peer returns as Data indication.
        peer.send_to(b"hello-client", relay).await.unwrap();
        let (n, _) = client.recv_from(&mut scratch).await.unwrap();
        let data_ind = StunMessage::decode(&scratch[..n]).unwrap();
        assert_eq!(data_ind.method, Method::Data);
        assert_eq!(data_ind.class, Class::Indication);
        assert_eq!(data_ind.xor_peer_address(), Some(peer_addr));
        assert_eq!(data_ind.data(), Some(&b"hello-client"[..]));

        // ChannelBind then ChannelData in both directions.
        let bind_req = StunMessage::new(Method::ChannelBind, Class::Request, [6; 12])
            .with(Attribute::ChannelNumber(0x4000))
            .with(Attribute::XorPeerAddress(peer_addr))
            .with(Attribute::Username(config.username.clone()))
            .with(Attribute::Realm(config.realm.clone()))
            .with(Attribute::Nonce(nonce.clone()))
            .encode(Some(&key));
        let bind_raw = udp_exchange(&client, server, &bind_req).await;
        assert!(check_integrity(&bind_raw, &key));
        assert_eq!(
            StunMessage::decode(&bind_raw).unwrap().class,
            Class::Success
        );

        let cd_out = encode_channel_data(0x4000, b"chan-out", false);
        client.send_to(&cd_out, server).await.unwrap();
        let (n, _) = peer.recv_from(&mut peer_buf).await.unwrap();
        assert_eq!(&peer_buf[..n], b"chan-out");

        peer.send_to(b"chan-in", relay).await.unwrap();
        let (n, _) = client.recv_from(&mut scratch).await.unwrap();
        assert_eq!(
            decode_channel_data(&scratch[..n]).unwrap(),
            (0x4000, &b"chan-in"[..])
        );

        // Refresh with LIFETIME 0 removes the allocation.
        let dealloc_req = StunMessage::new(Method::Refresh, Class::Request, [7; 12])
            .with(Attribute::Lifetime(0))
            .with(Attribute::Username(config.username))
            .with(Attribute::Realm(config.realm))
            .with(Attribute::Nonce(nonce))
            .encode(Some(&key));
        let dealloc_raw = udp_exchange(&client, server, &dealloc_req).await;
        assert!(check_integrity(&dealloc_raw, &key));
        let dealloc_ans = StunMessage::decode(&dealloc_raw).unwrap();
        assert_eq!(dealloc_ans.class, Class::Success);
        assert_eq!(dealloc_ans.lifetime(), Some(0));

        let counters = standin.counters();
        assert_eq!(counters.allocations, 1);
        assert_eq!(counters.permissions, 1);
        assert_eq!(counters.channel_binds, 1);
        assert_eq!(counters.deallocations, 1);
        assert_eq!(counters.relayed_to_peer, 2);
        assert_eq!(counters.relayed_to_client, 2);
    })
    .await
    .expect("UDP TURN test timed out");
}

#[tokio::test]
async fn turn_tls_allocate_and_channel_data() {
    timeout(TEST_TIMEOUT, async {
        let config = TurnStandInConfig::default();
        let key = long_term_key(&config.username, &config.realm, &config.password);
        let standin = TurnStandIn::start(config.clone()).await;
        let port = tls_port_from_url(&standin.tls_url());

        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(standin.certificate_der()))
            .expect("add stand-in certificate");
        #[allow(deprecated)] // The workspace selects `ring` for rustls.
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();

        let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let connector = TlsConnector::from(Arc::new(tls_config));
        let server_name = ServerName::try_from("localhost").unwrap();
        let mut tls = connector.connect(server_name, tcp).await.unwrap();

        let req1 = StunMessage::new(Method::Allocate, Class::Request, [10; 12])
            .with(Attribute::RequestedTransport(TRANSPORT_UDP))
            .encode(None);
        tls.write_all(&req1).await.unwrap();
        let raw1 = read_frame(&mut tls).await.unwrap().unwrap();
        let ans1 = StunMessage::decode(&raw1).unwrap();
        assert_eq!(ans1.error_code().map(|(c, _)| c), Some(401));
        let nonce = ans1.nonce().unwrap().to_owned();

        let req2 = StunMessage::new(Method::Allocate, Class::Request, [11; 12])
            .with(Attribute::RequestedTransport(TRANSPORT_UDP))
            .with(Attribute::Username(config.username.clone()))
            .with(Attribute::Realm(config.realm.clone()))
            .with(Attribute::Nonce(nonce.clone()))
            .encode(Some(&key));
        tls.write_all(&req2).await.unwrap();
        let raw2 = read_frame(&mut tls).await.unwrap().unwrap();
        assert!(check_integrity(&raw2, &key));
        let ans2 = StunMessage::decode(&raw2).unwrap();
        assert_eq!(ans2.class, Class::Success);
        let relay = ans2.xor_relayed_address().unwrap();

        // ChannelBind also installs permission; use a 5-byte payload to check TCP padding.
        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let SocketAddr::V4(peer_addr) = peer.local_addr().unwrap() else {
            panic!("expected IPv4 peer address");
        };
        let bind_req = StunMessage::new(Method::ChannelBind, Class::Request, [12; 12])
            .with(Attribute::ChannelNumber(0x4001))
            .with(Attribute::XorPeerAddress(peer_addr))
            .with(Attribute::Username(config.username.clone()))
            .with(Attribute::Realm(config.realm.clone()))
            .with(Attribute::Nonce(nonce.clone()))
            .encode(Some(&key));
        tls.write_all(&bind_req).await.unwrap();
        let bind_raw = read_frame(&mut tls).await.unwrap().unwrap();
        assert_eq!(
            StunMessage::decode(&bind_raw).unwrap().class,
            Class::Success
        );

        let cd_out = encode_channel_data(0x4001, b"12345", true);
        assert_eq!(cd_out.len(), 12);
        tls.write_all(&cd_out).await.unwrap();
        let mut peer_buf = [0u8; 64];
        let (n, _) = peer.recv_from(&mut peer_buf).await.unwrap();
        assert_eq!(&peer_buf[..n], b"12345");

        peer.send_to(b"abcde", relay).await.unwrap();
        let cd_in = read_frame(&mut tls).await.unwrap().unwrap();
        assert_eq!(
            decode_channel_data(&cd_in).unwrap(),
            (0x4001, &b"abcde"[..])
        );

        let dealloc = StunMessage::new(Method::Refresh, Class::Request, [13; 12])
            .with(Attribute::Lifetime(0))
            .with(Attribute::Username(config.username))
            .with(Attribute::Realm(config.realm))
            .with(Attribute::Nonce(nonce))
            .encode(Some(&key));
        tls.write_all(&dealloc).await.unwrap();
        let _ = read_frame(&mut tls).await.unwrap().unwrap();

        let counters = standin.counters();
        assert_eq!(counters.allocations, 1);
        assert_eq!(counters.deallocations, 1);
        assert_eq!(counters.tls_requests, 4);
    })
    .await
    .expect("TLS TURN test timed out");
}

#[tokio::test]
async fn turn_udp_blocked_and_refuse_credentials() {
    timeout(TEST_TIMEOUT, async {
        let config = TurnStandInConfig::default();
        let key = long_term_key(&config.username, &config.realm, &config.password);
        let standin = TurnStandIn::start(config.clone()).await;
        let server = udp_addr_from_url(&standin.udp_url());
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();

        standin.set_udp_blocked(true);
        let req = StunMessage::new(Method::Allocate, Class::Request, [20; 12])
            .with(Attribute::RequestedTransport(TRANSPORT_UDP))
            .encode(None);
        client.send_to(&req, server).await.unwrap();
        let mut buf = [0u8; 256];
        assert!(
            timeout(Duration::from_millis(300), client.recv_from(&mut buf))
                .await
                .is_err()
        );

        standin.set_udp_blocked(false);
        let challenge = StunMessage::decode(&udp_exchange(&client, server, &req).await).unwrap();
        let nonce = challenge.nonce().unwrap().to_owned();

        standin.set_refuse_credentials(true);
        let auth_req = StunMessage::new(Method::Allocate, Class::Request, [21; 12])
            .with(Attribute::RequestedTransport(TRANSPORT_UDP))
            .with(Attribute::Username(config.username))
            .with(Attribute::Realm(config.realm))
            .with(Attribute::Nonce(nonce))
            .encode(Some(&key));
        let ans = StunMessage::decode(&udp_exchange(&client, server, &auth_req).await).unwrap();
        assert_eq!(ans.class, Class::Error);
        assert_eq!(ans.error_code().map(|(c, _)| c), Some(401));
    })
    .await
    .expect("fault injection test timed out");
}

#[tokio::test]
async fn turn_drop_rule_counts_only_srtp() {
    timeout(TEST_TIMEOUT, async {
        let config = TurnStandInConfig::default();
        let key = long_term_key(&config.username, &config.realm, &config.password);
        let standin = TurnStandIn::start(config.clone()).await;
        let server = udp_addr_from_url(&standin.udp_url());
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let SocketAddr::V4(peer_addr) = peer.local_addr().unwrap() else {
            panic!("expected IPv4 peer address");
        };

        let req1 = StunMessage::new(Method::Allocate, Class::Request, [30; 12])
            .with(Attribute::RequestedTransport(TRANSPORT_UDP))
            .encode(None);
        let nonce = StunMessage::decode(&udp_exchange(&client, server, &req1).await)
            .unwrap()
            .nonce()
            .unwrap()
            .to_owned();
        let req2 = StunMessage::new(Method::Allocate, Class::Request, [31; 12])
            .with(Attribute::RequestedTransport(TRANSPORT_UDP))
            .with(Attribute::Username(config.username.clone()))
            .with(Attribute::Realm(config.realm.clone()))
            .with(Attribute::Nonce(nonce.clone()))
            .encode(Some(&key));
        let relay = StunMessage::decode(&udp_exchange(&client, server, &req2).await)
            .unwrap()
            .xor_relayed_address()
            .unwrap();

        let bind_req = StunMessage::new(Method::ChannelBind, Class::Request, [32; 12])
            .with(Attribute::ChannelNumber(0x4002))
            .with(Attribute::XorPeerAddress(peer_addr))
            .with(Attribute::Username(config.username))
            .with(Attribute::Realm(config.realm))
            .with(Attribute::Nonce(nonce))
            .encode(Some(&key));
        let _ = udp_exchange(&client, server, &bind_req).await;

        standin.set_drop_to_client(Some(DropRule { every: 2, max: 2 }));

        // Non-SRTP packets (STUN 0x00, DTLS 0x16) are never counted or dropped.
        let outgoing: Vec<Vec<u8>> = vec![
            vec![0x00, 1], // STUN
            vec![0x80, 1], // SRTP #1 -> keep
            vec![0x16, 2], // DTLS
            vec![0x80, 2], // SRTP #2 -> drop
            vec![0xbf, 3], // SRTP #3 (191) -> keep
            vec![0x17, 4], // DTLS
            vec![0x80, 4], // SRTP #4 -> drop
            vec![0x80, 5], // SRTP #5 -> keep (max reached)
            vec![0x80, 6], // SRTP #6 -> keep (max reached)
        ];
        for pkt in &outgoing {
            peer.send_to(pkt, relay).await.unwrap();
        }

        let mut received = Vec::new();
        let mut buf = [0u8; 256];
        while let Ok(Ok((n, _))) =
            timeout(Duration::from_millis(200), client.recv_from(&mut buf)).await
        {
            let (ch, data) = decode_channel_data(&buf[..n]).unwrap();
            assert_eq!(ch, 0x4002);
            received.push(data.to_vec());
            if received.len() == 7 {
                break;
            }
        }

        assert_eq!(
            received,
            vec![
                vec![0x00, 1],
                vec![0x80, 1],
                vec![0x16, 2],
                vec![0xbf, 3],
                vec![0x17, 4],
                vec![0x80, 5],
                vec![0x80, 6],
            ]
        );
        let counters = standin.counters();
        assert_eq!(counters.dropped, 2);
        assert_eq!(counters.relayed_to_client, 7);
    })
    .await
    .expect("drop rule test timed out");
}
