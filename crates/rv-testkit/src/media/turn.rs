//! Local UDP and TLS TURN stand-in for tests.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};

use rustls::ServerConfig;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncWriteExt as _, split};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

use super::stun::{
    Attribute, Class, Method, StunMessage, TRANSPORT_UDP, TransactionId, check_integrity,
    decode_channel_data, encode_channel_data, is_stun, long_term_key, read_frame,
};

const DEFAULT_LIFETIME_SECS: u32 = 600;
const UDP_BUFFER_BYTES: usize = 65_536;
const CHANNEL_MIN: u16 = 0x4000;
const CHANNEL_MAX: u16 = 0x7fff;

/// Credentials and realm for [`TurnStandIn`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnStandInConfig {
    /// The TURN username.
    pub username: String,
    /// The TURN password.
    pub password: String,
    /// The TURN realm.
    pub realm: String,
}

impl Default for TurnStandInConfig {
    fn default() -> Self {
        Self {
            username: "test-turn-user".to_owned(),
            password: "test-turn-password".to_owned(),
            realm: "test-turn.example".to_owned(),
        }
    }
}

/// Fault rule that drops selected SRTP packets sent from a relay to a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DropRule {
    /// Drop each `every`-th SRTP packet (first byte 128 to 191).
    pub every: u32,
    /// Stop drops after `max` packets in total.
    pub max: u32,
}

/// Counters collected by [`TurnStandIn`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnStandInCounters {
    /// Number of successful allocations.
    pub allocations: u32,
    /// Number of successful non-zero refreshes.
    pub refreshes: u32,
    /// Number of allocations removed by a refresh with lifetime 0.
    pub deallocations: u32,
    /// Number of successful `CreatePermission` requests.
    pub permissions: u32,
    /// Number of successful `ChannelBind` requests.
    pub channel_binds: u32,
    /// Number of STUN requests handled on UDP.
    pub udp_requests: u32,
    /// Number of STUN requests handled on TLS.
    pub tls_requests: u32,
    /// Number of SRTP packets dropped by [`DropRule`].
    pub dropped: u32,
    /// Number of peer packets sent to a client.
    pub relayed_to_client: u64,
    /// Number of client packets sent to a peer.
    pub relayed_to_peer: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ClientKey {
    Udp(SocketAddrV4),
    Tls(u64),
}

impl ClientKey {
    const fn is_tls(self) -> bool {
        matches!(self, Self::Tls(_))
    }
}

#[derive(Clone)]
enum ClientSender {
    Udp {
        socket: Arc<UdpSocket>,
        addr: SocketAddr,
    },
    Tls(mpsc::UnboundedSender<Vec<u8>>),
}

impl ClientSender {
    async fn send(&self, bytes: Vec<u8>) {
        match self {
            Self::Udp { socket, addr } => {
                let _ = socket.send_to(&bytes, addr).await;
            }
            Self::Tls(tx) => {
                let _ = tx.send(bytes);
            }
        }
    }
}

struct Allocation {
    relay_socket: Arc<UdpSocket>,
    permissions: HashSet<IpAddr>,
    channel_to_peer: HashMap<u16, SocketAddrV4>,
    peer_to_channel: HashMap<SocketAddrV4, u16>,
    relay_task: JoinHandle<()>,
}

impl Drop for Allocation {
    fn drop(&mut self) {
        self.relay_task.abort();
    }
}

struct SharedState {
    config: TurnStandInConfig,
    key: [u8; 16],
    nonce_counter: u64,
    current_nonce: String,
    valid_nonces: HashSet<String>,
    udp_blocked: bool,
    refuse_credentials: bool,
    drop_rule: Option<DropRule>,
    srtp_seen: u64,
    drop_used: u32,
    counters: TurnStandInCounters,
    allocations: HashMap<ClientKey, Allocation>,
    tls_tasks: HashMap<u64, JoinHandle<()>>,
}

impl SharedState {
    fn new(config: TurnStandInConfig) -> Self {
        let key = long_term_key(&config.username, &config.realm, &config.password);
        let initial_nonce = "nonce-1".to_owned();
        let mut valid_nonces = HashSet::new();
        valid_nonces.insert(initial_nonce.clone());
        Self {
            config,
            key,
            nonce_counter: 1,
            current_nonce: initial_nonce,
            valid_nonces,
            udp_blocked: false,
            refuse_credentials: false,
            drop_rule: None,
            srtp_seen: 0,
            drop_used: 0,
            counters: TurnStandInCounters::default(),
            allocations: HashMap::new(),
            tls_tasks: HashMap::new(),
        }
    }

    fn issue_nonce(&mut self) -> String {
        self.nonce_counter += 1;
        let nonce = format!("nonce-{}", self.nonce_counter);
        self.current_nonce = nonce.clone();
        self.valid_nonces.insert(nonce.clone());
        nonce
    }
}

/// An in-process TURN server on `127.0.0.1` with one UDP socket and one TLS listener.
///
/// The background tasks and relay sockets stop when the stand-in drops.
pub struct TurnStandIn {
    username: String,
    password: String,
    udp_port: u16,
    tls_port: u16,
    cert_der: Vec<u8>,
    state: Arc<Mutex<SharedState>>,
    udp_task: JoinHandle<()>,
    tls_task: JoinHandle<()>,
}

impl TurnStandIn {
    /// Start the TURN stand-in on loopback with free UDP and TCP ports.
    pub async fn start(config: TurnStandInConfig) -> Self {
        let udp_socket = Arc::new(
            UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("bind TURN stand-in UDP port"),
        );
        let udp_port = udp_socket.local_addr().expect("read TURN UDP port").port();

        let tcp_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind TURN stand-in TCP port");
        let tls_port = tcp_listener
            .local_addr()
            .expect("read TURN TCP port")
            .port();

        let (cert_der, acceptor) = build_tls_acceptor();
        let username = config.username.clone();
        let password = config.password.clone();
        let state = Arc::new(Mutex::new(SharedState::new(config)));

        let udp_state = Arc::clone(&state);
        let udp_task = tokio::spawn(run_udp_loop(udp_socket, udp_state));

        let tls_state = Arc::clone(&state);
        let tls_task = tokio::spawn(run_tls_accept_loop(tcp_listener, acceptor, tls_state));

        Self {
            username,
            password,
            udp_port,
            tls_port,
            cert_der,
            state,
            udp_task,
            tls_task,
        }
    }

    /// Return the UDP TURN URL (`turn:127.0.0.1:<port>`).
    pub fn udp_url(&self) -> String {
        format!("turn:127.0.0.1:{}", self.udp_port)
    }

    /// Return the TLS TURN URL (`turns:localhost:<port>?transport=tcp`).
    pub fn tls_url(&self) -> String {
        format!("turns:localhost:{}?transport=tcp", self.tls_port)
    }

    /// Return the DER bytes of the self-signed TLS certificate for `localhost`.
    pub fn certificate_der(&self) -> Vec<u8> {
        self.cert_der.clone()
    }

    /// Return the configured TURN username.
    pub fn username(&self) -> &str {
        &self.username
    }

    /// Return the configured TURN password.
    pub fn password(&self) -> &str {
        &self.password
    }

    /// Set whether the UDP socket ignores each incoming datagram.
    pub fn set_udp_blocked(&self, blocked: bool) {
        self.state.lock().expect("TURN state lock").udp_blocked = blocked;
    }

    /// Set or clear the SRTP drop rule for relayed packets sent to a client.
    pub fn set_drop_to_client(&self, rule: Option<DropRule>) {
        let mut guard = self.state.lock().expect("TURN state lock");
        guard.drop_rule = rule;
        guard.srtp_seen = 0;
        guard.drop_used = 0;
    }

    /// Set whether every `Allocate` request gets `401`, also with valid credentials.
    pub fn set_refuse_credentials(&self, refuse: bool) {
        self.state
            .lock()
            .expect("TURN state lock")
            .refuse_credentials = refuse;
    }

    /// Return a snapshot of the stand-in counters.
    pub fn counters(&self) -> TurnStandInCounters {
        self.state.lock().expect("TURN state lock").counters
    }
}

impl Drop for TurnStandIn {
    fn drop(&mut self) {
        self.udp_task.abort();
        self.tls_task.abort();
        if let Ok(mut guard) = self.state.lock() {
            guard.allocations.clear();
            for (_, handle) in guard.tls_tasks.drain() {
                handle.abort();
            }
        }
    }
}

fn build_tls_acceptor() -> (Vec<u8>, TlsAcceptor) {
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
        .expect("generate self-signed localhost certificate");
    let cert_der = certified.cert.der().to_vec();
    let cert_chain = vec![certified.cert.der().clone()];
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        certified.signing_key.serialize_der(),
    ));

    #[allow(deprecated)] // The design selects `ring` for rustls.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("configure TLS versions")
        .with_no_client_auth()
        .with_single_cert(cert_chain, key_der)
        .expect("configure TLS server certificate");

    (cert_der, TlsAcceptor::from(Arc::new(server_config)))
}

async fn run_udp_loop(socket: Arc<UdpSocket>, state: Arc<Mutex<SharedState>>) {
    let mut buf = vec![0u8; UDP_BUFFER_BYTES];
    loop {
        let Ok((len, src)) = socket.recv_from(&mut buf).await else {
            break;
        };
        let SocketAddr::V4(src_v4) = src else {
            continue;
        };
        let blocked = state.lock().expect("TURN state lock").udp_blocked;
        if blocked {
            continue;
        }
        let sender = ClientSender::Udp {
            socket: Arc::clone(&socket),
            addr: src,
        };
        handle_frame(&buf[..len], ClientKey::Udp(src_v4), src_v4, sender, &state).await;
    }
}

async fn run_tls_accept_loop(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    state: Arc<Mutex<SharedState>>,
) {
    let mut next_id: u64 = 1;
    loop {
        let Ok((stream, peer)) = listener.accept().await else {
            break;
        };
        let SocketAddr::V4(peer_v4) = peer else {
            continue;
        };
        let conn_id = next_id;
        next_id += 1;
        let acceptor = acceptor.clone();
        let conn_state = Arc::clone(&state);
        let handle = tokio::spawn(async move {
            run_tls_connection(conn_id, stream, peer_v4, acceptor, Arc::clone(&conn_state)).await;
            let mut guard = conn_state.lock().expect("TURN state lock");
            guard.allocations.remove(&ClientKey::Tls(conn_id));
            guard.tls_tasks.remove(&conn_id);
        });
        state
            .lock()
            .expect("TURN state lock")
            .tls_tasks
            .insert(conn_id, handle);
    }
}

async fn run_tls_connection(
    conn_id: u64,
    stream: TcpStream,
    peer: SocketAddrV4,
    acceptor: TlsAcceptor,
    state: Arc<Mutex<SharedState>>,
) {
    let _ = stream.set_nodelay(true);
    let Ok(tls_stream) = acceptor.accept(stream).await else {
        return;
    };
    let (mut reader, mut writer) = split(tls_stream);
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let writer_task = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if writer.write_all(&frame).await.is_err() {
                break;
            }
            if writer.flush().await.is_err() {
                break;
            }
        }
    });

    let sender = ClientSender::Tls(tx);
    let key = ClientKey::Tls(conn_id);
    while let Ok(Some(frame)) = read_frame(&mut reader).await {
        handle_frame(&frame, key, peer, sender.clone(), &state).await;
    }
    writer_task.abort();
}

enum FrameAction {
    None,
    Reply(Vec<u8>),
    Allocate {
        transaction: TransactionId,
        lifetime: u32,
        key: [u8; 16],
    },
    Forward {
        relay: Arc<UdpSocket>,
        peer: SocketAddrV4,
        data: Vec<u8>,
    },
}

async fn handle_frame(
    raw: &[u8],
    client_key: ClientKey,
    client_addr: SocketAddrV4,
    sender: ClientSender,
    state: &Arc<Mutex<SharedState>>,
) {
    if raw.is_empty() {
        return;
    }
    let action = if is_stun(raw) {
        let Ok(msg) = StunMessage::decode(raw) else {
            return;
        };
        process_stun(raw, &msg, client_key, client_addr, state)
    } else if raw[0] & 0xc0 == 0x40 {
        let Ok((channel, data)) = decode_channel_data(raw) else {
            return;
        };
        process_channel_data(client_key, channel, data, state)
    } else {
        FrameAction::None
    };

    match action {
        FrameAction::None => {}
        FrameAction::Reply(bytes) => sender.send(bytes).await,
        FrameAction::Forward { relay, peer, data } => {
            let _ = relay.send_to(&data, peer).await;
        }
        FrameAction::Allocate {
            transaction,
            lifetime,
            key,
        } => {
            let reply = finish_allocate(
                client_key,
                client_addr,
                transaction,
                lifetime,
                &key,
                sender.clone(),
                state,
            )
            .await;
            sender.send(reply).await;
        }
    }
}

async fn finish_allocate(
    client_key: ClientKey,
    client_addr: SocketAddrV4,
    transaction: TransactionId,
    lifetime: u32,
    key: &[u8; 16],
    sender: ClientSender,
    state: &Arc<Mutex<SharedState>>,
) -> Vec<u8> {
    let Ok(relay_raw) = UdpSocket::bind("127.0.0.1:0").await else {
        return error_reply(
            Method::Allocate,
            transaction,
            500,
            "Server Error",
            None,
            None,
        );
    };
    let Ok(SocketAddr::V4(relay_addr)) = relay_raw.local_addr() else {
        return error_reply(
            Method::Allocate,
            transaction,
            500,
            "Server Error",
            None,
            None,
        );
    };
    let relay_socket = Arc::new(relay_raw);

    let mut guard = state.lock().expect("TURN state lock");
    if guard.allocations.contains_key(&client_key) {
        return signed_error_reply(
            Method::Allocate,
            transaction,
            437,
            "Allocation Mismatch",
            key,
        );
    }

    let relay_task = tokio::spawn(run_relay_loop(
        client_key,
        Arc::clone(&relay_socket),
        sender,
        Arc::clone(state),
    ));
    guard.allocations.insert(
        client_key,
        Allocation {
            relay_socket,
            permissions: HashSet::new(),
            channel_to_peer: HashMap::new(),
            peer_to_channel: HashMap::new(),
            relay_task,
        },
    );
    guard.counters.allocations += 1;

    StunMessage::new(Method::Allocate, Class::Success, transaction)
        .with(Attribute::XorRelayedAddress(relay_addr))
        .with(Attribute::XorMappedAddress(client_addr))
        .with(Attribute::Lifetime(lifetime))
        .encode(Some(key))
}

fn process_channel_data(
    client_key: ClientKey,
    channel: u16,
    data: &[u8],
    state: &Arc<Mutex<SharedState>>,
) -> FrameAction {
    let mut guard = state.lock().expect("TURN state lock");
    let Some(alloc) = guard.allocations.get(&client_key) else {
        return FrameAction::None;
    };
    let Some(&peer) = alloc.channel_to_peer.get(&channel) else {
        return FrameAction::None;
    };
    if !alloc.permissions.contains(&IpAddr::V4(*peer.ip())) {
        return FrameAction::None;
    }
    let relay = Arc::clone(&alloc.relay_socket);
    guard.counters.relayed_to_peer += 1;
    FrameAction::Forward {
        relay,
        peer,
        data: data.to_vec(),
    }
}

fn process_stun(
    raw: &[u8],
    msg: &StunMessage,
    client_key: ClientKey,
    client_addr: SocketAddrV4,
    state: &Arc<Mutex<SharedState>>,
) -> FrameAction {
    match msg.class {
        Class::Indication if msg.method == Method::Send => {
            let (Some(peer), Some(data)) = (msg.xor_peer_address(), msg.data()) else {
                return FrameAction::None;
            };
            let mut guard = state.lock().expect("TURN state lock");
            let Some(alloc) = guard.allocations.get(&client_key) else {
                return FrameAction::None;
            };
            if !alloc.permissions.contains(&IpAddr::V4(*peer.ip())) {
                return FrameAction::None;
            }
            let relay = Arc::clone(&alloc.relay_socket);
            guard.counters.relayed_to_peer += 1;
            FrameAction::Forward {
                relay,
                peer,
                data: data.to_vec(),
            }
        }
        Class::Request => process_request(raw, msg, client_key, client_addr, state),
        _ => FrameAction::None,
    }
}

fn process_request(
    raw: &[u8],
    msg: &StunMessage,
    client_key: ClientKey,
    client_addr: SocketAddrV4,
    state: &Arc<Mutex<SharedState>>,
) -> FrameAction {
    let mut guard = state.lock().expect("TURN state lock");
    if client_key.is_tls() {
        guard.counters.tls_requests += 1;
    } else {
        guard.counters.udp_requests += 1;
    }

    if msg.method == Method::Binding {
        let reply = StunMessage::new(Method::Binding, Class::Success, msg.transaction)
            .with(Attribute::XorMappedAddress(client_addr))
            .encode(None);
        return FrameAction::Reply(reply);
    }

    if msg.method == Method::Allocate && guard.refuse_credentials {
        let reply = error_reply(
            Method::Allocate,
            msg.transaction,
            401,
            "Unauthorized",
            Some(&guard.config.realm),
            Some(&guard.current_nonce),
        );
        return FrameAction::Reply(reply);
    }

    if !msg.has_message_integrity() {
        let reply = error_reply(
            msg.method,
            msg.transaction,
            401,
            "Unauthorized",
            Some(&guard.config.realm),
            Some(&guard.current_nonce),
        );
        return FrameAction::Reply(reply);
    }

    let Some(nonce) = msg.nonce() else {
        let reply = error_reply(
            msg.method,
            msg.transaction,
            401,
            "Unauthorized",
            Some(&guard.config.realm),
            Some(&guard.current_nonce),
        );
        return FrameAction::Reply(reply);
    };
    if !guard.valid_nonces.contains(nonce) {
        let next_nonce = guard.issue_nonce();
        let reply = error_reply(
            msg.method,
            msg.transaction,
            438,
            "Stale Nonce",
            Some(&guard.config.realm),
            Some(&next_nonce),
        );
        return FrameAction::Reply(reply);
    }

    let valid_user = msg.username() == Some(guard.config.username.as_str());
    let valid_realm = msg.realm() == Some(guard.config.realm.as_str());
    if !valid_user || !valid_realm || !check_integrity(raw, &guard.key) {
        let reply = error_reply(
            msg.method,
            msg.transaction,
            401,
            "Unauthorized",
            Some(&guard.config.realm),
            Some(&guard.current_nonce),
        );
        return FrameAction::Reply(reply);
    }

    let key = guard.key;
    match msg.method {
        Method::Allocate => {
            if let Some(proto) = msg.requested_transport()
                && proto != TRANSPORT_UDP
            {
                return FrameAction::Reply(signed_error_reply(
                    Method::Allocate,
                    msg.transaction,
                    442,
                    "Unsupported Transport Protocol",
                    &key,
                ));
            }
            if guard.allocations.contains_key(&client_key) {
                return FrameAction::Reply(signed_error_reply(
                    Method::Allocate,
                    msg.transaction,
                    437,
                    "Allocation Mismatch",
                    &key,
                ));
            }
            let lifetime = msg.lifetime().unwrap_or(DEFAULT_LIFETIME_SECS);
            FrameAction::Allocate {
                transaction: msg.transaction,
                lifetime,
                key,
            }
        }
        Method::Refresh => {
            if !guard.allocations.contains_key(&client_key) {
                return FrameAction::Reply(signed_error_reply(
                    Method::Refresh,
                    msg.transaction,
                    437,
                    "Allocation Mismatch",
                    &key,
                ));
            }
            let lifetime = msg.lifetime().unwrap_or(DEFAULT_LIFETIME_SECS);
            if lifetime == 0 {
                guard.allocations.remove(&client_key);
                guard.counters.deallocations += 1;
            } else {
                guard.counters.refreshes += 1;
            }
            let reply = StunMessage::new(Method::Refresh, Class::Success, msg.transaction)
                .with(Attribute::Lifetime(lifetime))
                .encode(Some(&key));
            FrameAction::Reply(reply)
        }
        Method::CreatePermission => {
            let peers = msg.xor_peer_addresses();
            if peers.is_empty() {
                return FrameAction::Reply(signed_error_reply(
                    Method::CreatePermission,
                    msg.transaction,
                    400,
                    "Bad Request",
                    &key,
                ));
            }
            let Some(alloc) = guard.allocations.get_mut(&client_key) else {
                return FrameAction::Reply(signed_error_reply(
                    Method::CreatePermission,
                    msg.transaction,
                    437,
                    "Allocation Mismatch",
                    &key,
                ));
            };
            for peer in peers {
                alloc.permissions.insert(IpAddr::V4(*peer.ip()));
            }
            guard.counters.permissions += 1;
            let reply = StunMessage::new(Method::CreatePermission, Class::Success, msg.transaction)
                .encode(Some(&key));
            FrameAction::Reply(reply)
        }
        Method::ChannelBind => {
            let (Some(channel), Some(peer)) = (msg.channel_number(), msg.xor_peer_address()) else {
                return FrameAction::Reply(signed_error_reply(
                    Method::ChannelBind,
                    msg.transaction,
                    400,
                    "Bad Request",
                    &key,
                ));
            };
            if !(CHANNEL_MIN..=CHANNEL_MAX).contains(&channel) {
                return FrameAction::Reply(signed_error_reply(
                    Method::ChannelBind,
                    msg.transaction,
                    400,
                    "Bad Request",
                    &key,
                ));
            }
            let Some(alloc) = guard.allocations.get_mut(&client_key) else {
                return FrameAction::Reply(signed_error_reply(
                    Method::ChannelBind,
                    msg.transaction,
                    437,
                    "Allocation Mismatch",
                    &key,
                ));
            };
            let channel_conflict = alloc
                .channel_to_peer
                .get(&channel)
                .is_some_and(|existing| *existing != peer);
            let peer_conflict = alloc
                .peer_to_channel
                .get(&peer)
                .is_some_and(|existing| *existing != channel);
            if channel_conflict || peer_conflict {
                return FrameAction::Reply(signed_error_reply(
                    Method::ChannelBind,
                    msg.transaction,
                    400,
                    "Bad Request",
                    &key,
                ));
            }
            alloc.permissions.insert(IpAddr::V4(*peer.ip()));
            alloc.channel_to_peer.insert(channel, peer);
            alloc.peer_to_channel.insert(peer, channel);
            guard.counters.channel_binds += 1;
            let reply = StunMessage::new(Method::ChannelBind, Class::Success, msg.transaction)
                .encode(Some(&key));
            FrameAction::Reply(reply)
        }
        Method::Binding | Method::Send | Method::Data => FrameAction::None,
    }
}

async fn run_relay_loop(
    client_key: ClientKey,
    relay_socket: Arc<UdpSocket>,
    sender: ClientSender,
    state: Arc<Mutex<SharedState>>,
) {
    let mut buf = vec![0u8; UDP_BUFFER_BYTES];
    let mut ind_seq: u64 = 1;
    loop {
        let Ok((len, src)) = relay_socket.recv_from(&mut buf).await else {
            break;
        };
        let SocketAddr::V4(peer) = src else {
            continue;
        };
        let data = &buf[..len];

        let frame = {
            let mut guard = state.lock().expect("TURN state lock");
            let allowed = guard
                .allocations
                .get(&client_key)
                .is_some_and(|alloc| alloc.permissions.contains(&IpAddr::V4(*peer.ip())));
            if !allowed {
                continue;
            }

            if should_drop_srtp(&mut guard, data) {
                continue;
            }

            let channel = guard
                .allocations
                .get(&client_key)
                .and_then(|alloc| alloc.peer_to_channel.get(&peer).copied());
            guard.counters.relayed_to_client += 1;

            if let Some(ch) = channel {
                encode_channel_data(ch, data, client_key.is_tls())
            } else {
                let mut tx = [0u8; 12];
                tx[4..12].copy_from_slice(&ind_seq.to_be_bytes());
                ind_seq = ind_seq.wrapping_add(1);
                StunMessage::new(Method::Data, Class::Indication, tx)
                    .with(Attribute::XorPeerAddress(peer))
                    .with(Attribute::Data(data.to_vec()))
                    .encode(None)
            }
        };

        sender.send(frame).await;
    }
}

fn should_drop_srtp(state: &mut SharedState, data: &[u8]) -> bool {
    let is_srtp = data
        .first()
        .is_some_and(|&byte| (128..=191).contains(&byte));
    if !is_srtp {
        return false;
    }
    let Some(rule) = state.drop_rule else {
        return false;
    };
    if rule.every == 0 || state.drop_used >= rule.max {
        return false;
    }
    state.srtp_seen += 1;
    if state.srtp_seen.is_multiple_of(u64::from(rule.every)) {
        state.drop_used += 1;
        state.counters.dropped += 1;
        true
    } else {
        false
    }
}

fn error_reply(
    method: Method,
    transaction: TransactionId,
    code: u16,
    reason: &str,
    realm: Option<&str>,
    nonce: Option<&str>,
) -> Vec<u8> {
    let mut msg = StunMessage::new(method, Class::Error, transaction).with(Attribute::ErrorCode {
        code,
        reason: reason.to_owned(),
    });
    if let Some(realm) = realm {
        msg = msg.with(Attribute::Realm(realm.to_owned()));
    }
    if let Some(nonce) = nonce {
        msg = msg.with(Attribute::Nonce(nonce.to_owned()));
    }
    msg.encode(None)
}

fn signed_error_reply(
    method: Method,
    transaction: TransactionId,
    code: u16,
    reason: &str,
    key: &[u8],
) -> Vec<u8> {
    StunMessage::new(method, Class::Error, transaction)
        .with(Attribute::ErrorCode {
            code,
            reason: reason.to_owned(),
        })
        .encode(Some(key))
}
