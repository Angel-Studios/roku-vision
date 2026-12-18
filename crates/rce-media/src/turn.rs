//! The sans-IO TURN client state machine (RFC 8656).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use crate::error::{MediaError, MediaErrorKind, Stage};
use crate::params::TurnTransport;
use crate::secret::MediaSecret;
use crate::stun::{
    self, Attribute, ChannelData, Class, Message, Method, TransactionId, long_term_key,
};

const REQUESTED_TRANSPORT_UDP: u8 = 17;
const ALLOCATE_LIFETIME_SECS: u32 = 600;
const UDP_INITIAL_RTO: Duration = Duration::from_millis(250);
const REFRESH_MARGIN: Duration = Duration::from_secs(60);
const MIN_MARGIN_LIFETIME: Duration = Duration::from_secs(120);
const PERMISSION_REFRESH: Duration = Duration::from_secs(240);
const CHANNEL_REFRESH: Duration = Duration::from_secs(540);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(500);
const FIRST_CHANNEL: u16 = 0x4000;
const LAST_CHANNEL: u16 = 0x4FFF;

/// Configuration for a [`TurnClient`].
#[derive(Debug, Clone)]
pub struct TurnConfig {
    /// The transport protocol between this client and the TURN server.
    pub transport: TurnTransport,
    /// The TURN username for long-term authentication.
    pub username: String,
    /// The TURN password for long-term authentication.
    pub password: MediaSecret,
    /// The `SOFTWARE` attribute value (for example `"roku-vision"`).
    pub software: &'static str,
    /// The maximum wait time for one request before a `Timeout` error.
    pub request_timeout: Duration,
}

/// The lifecycle state of a [`TurnClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnState {
    /// The initial `Allocate` handshake is in progress.
    Allocating,
    /// The client holds an active relay allocation.
    Allocated {
        /// The allocated relay address on the TURN server.
        relay: SocketAddr,
        /// The optional server-reflexive mapped address.
        mapped: Option<SocketAddr>,
    },
    /// The client sent a `Refresh` with lifetime zero.
    Closing,
    /// The allocation is closed.
    Closed,
    /// The allocation failed.
    Failed,
}

/// An event emitted by [`TurnClient::handle_input`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnEvent {
    /// The `Allocate` request succeeded.
    Allocated {
        /// The allocated relay address.
        relay: SocketAddr,
        /// The optional server-reflexive mapped address.
        mapped: Option<SocketAddr>,
        /// The allocation lifetime granted by the server.
        lifetime: Duration,
    },
    /// A `CreatePermission` request succeeded for the peer IP address.
    PermissionReady {
        /// The permitted peer IP address.
        peer: IpAddr,
    },
    /// A `ChannelBind` request succeeded for the peer address.
    ChannelReady {
        /// The bound peer socket address.
        peer: SocketAddr,
        /// The assigned channel number.
        channel: u16,
    },
    /// Relayed payload bytes arrived from a peer.
    Data {
        /// The source peer socket address.
        peer: SocketAddr,
        /// The relayed payload bytes.
        data: Vec<u8>,
    },
    /// The allocation closed cleanly after a `close` call.
    Closed,
}

/// Diagnostic counters collected by a [`TurnClient`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnCounters {
    /// Initial STUN/TURN requests sent, with no retransmits.
    pub requests: u64,
    /// UDP request retransmits sent.
    pub retransmits: u64,
    /// Successful allocation refreshes, with no close request.
    pub refreshes: u64,
    /// Successful `CreatePermission` answers.
    pub permissions: u64,
    /// Successful `ChannelBind` answers.
    pub channel_binds: u64,
    /// `Send` indications queued for peers with no ready channel.
    pub send_indications: u64,
    /// `ChannelData` frames queued for peers with a ready channel.
    pub channel_data_sent: u64,
    /// Relayed `Data` events delivered from peers.
    pub data_received: u64,
    /// Failed or timed-out `CreatePermission` or `ChannelBind` attempts.
    pub peer_failures: u64,
}

struct Credentials {
    realm: String,
    nonce: String,
    key: [u8; 16],
}

#[derive(Debug, Clone, Copy)]
enum RequestKind {
    Allocate,
    Refresh,
    CreatePermission(IpAddr),
    ChannelBind { peer: SocketAddr, channel: u16 },
    Close,
}

struct PendingTx {
    kind: RequestKind,
    wire: Vec<u8>,
    authenticated: bool,
    stale_retried: bool,
    next_retransmit: Option<Instant>,
    retransmit_delay: Duration,
    deadline: Instant,
}

struct PermissionState {
    ready: bool,
    in_flight: bool,
    refresh_at: Option<Instant>,
}

struct ChannelState {
    channel: u16,
    ready: bool,
    in_flight: bool,
    refresh_at: Option<Instant>,
}

enum TxRng {
    System,
    #[cfg(test)]
    Seeded(u64),
}

impl TxRng {
    fn next_id(&mut self) -> TransactionId {
        match self {
            Self::System => {
                let mut id = [0u8; 12];
                getrandom::fill(&mut id).expect("system random source is available");
                id
            }
            #[cfg(test)]
            Self::Seeded(state) => {
                let mut id = [0u8; 12];
                let (chunks, _) = id.as_chunks_mut::<4>();
                for chunk in chunks {
                    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
                    let mut z = *state;
                    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                    z ^= z >> 31;
                    chunk.copy_from_slice(&(z as u32).to_be_bytes());
                }
                id
            }
        }
    }
}

/// A sans-IO TURN client for one allocation.
pub struct TurnClient {
    config: TurnConfig,
    rng: TxRng,
    state: TurnState,
    credentials: Option<Credentials>,
    outbox: VecDeque<Vec<u8>>,
    pending: BTreeMap<TransactionId, PendingTx>,
    refresh_at: Option<Instant>,
    close_deadline: Option<Instant>,
    peers: BTreeSet<SocketAddr>,
    queued_peers: VecDeque<SocketAddr>,
    permissions: BTreeMap<IpAddr, PermissionState>,
    channels: BTreeMap<SocketAddr, ChannelState>,
    channel_to_peer: BTreeMap<u16, SocketAddr>,
    next_channel: u16,
    counters: TurnCounters,
}

impl TurnClient {
    /// Create a new client and queue the initial `Allocate` request.
    pub fn new(config: TurnConfig, now: Instant) -> Self {
        Self::build(config, now, TxRng::System)
    }

    #[cfg(test)]
    pub(crate) fn with_rng(config: TurnConfig, now: Instant, seed: u64) -> Self {
        Self::build(config, now, TxRng::Seeded(seed))
    }

    fn build(config: TurnConfig, now: Instant, rng: TxRng) -> Self {
        let mut client = Self {
            config,
            rng,
            state: TurnState::Allocating,
            credentials: None,
            outbox: VecDeque::new(),
            pending: BTreeMap::new(),
            refresh_at: None,
            close_deadline: None,
            peers: BTreeSet::new(),
            queued_peers: VecDeque::new(),
            permissions: BTreeMap::new(),
            channels: BTreeMap::new(),
            channel_to_peer: BTreeMap::new(),
            next_channel: FIRST_CHANNEL,
            counters: TurnCounters::default(),
        };
        client.send_request(RequestKind::Allocate, false, false, now);
        client
    }

    /// Return the current client state.
    pub fn state(&self) -> &TurnState {
        &self.state
    }

    /// Return the allocated relay address when the state is `Allocated`.
    pub fn relay_addr(&self) -> Option<SocketAddr> {
        match self.state {
            TurnState::Allocated { relay, .. } => Some(relay),
            _ => None,
        }
    }

    /// Return the next encoded packet or frame to transmit to the TURN server.
    pub fn poll_transmit(&mut self) -> Option<Vec<u8>> {
        self.outbox.pop_front()
    }

    /// Return the earliest instant when [`Self::handle_timeout`] must run.
    pub fn poll_timeout(&self) -> Option<Instant> {
        if matches!(self.state, TurnState::Closed | TurnState::Failed) {
            return None;
        }

        self.pending
            .values()
            .flat_map(|tx| tx.next_retransmit.into_iter().chain([tx.deadline]))
            .chain(self.refresh_at)
            .chain(self.close_deadline)
            .chain(self.permissions.values().filter_map(|perm| perm.refresh_at))
            .chain(self.channels.values().filter_map(|ch| ch.refresh_at))
            .min()
    }

    /// Advance timers, retransmits, and refreshes to `now`.
    pub fn handle_timeout(&mut self, now: Instant) -> Result<(), MediaError> {
        if matches!(self.state, TurnState::Closed | TurnState::Failed) {
            return Ok(());
        }

        if matches!(self.state, TurnState::Closing)
            && self.close_deadline.is_some_and(|deadline| now >= deadline)
        {
            self.finish_close();
            return Ok(());
        }

        let expired: Vec<TransactionId> = self
            .pending
            .iter()
            .filter_map(|(id, tx)| (now >= tx.deadline).then_some(*id))
            .collect();

        for id in expired {
            let Some(tx) = self.pending.remove(&id) else {
                continue;
            };
            match tx.kind {
                RequestKind::Allocate | RequestKind::Refresh => {
                    return Err(self.fail(
                        MediaErrorKind::Timeout,
                        "TURN request reached its time limit",
                    ));
                }
                RequestKind::CreatePermission(_) | RequestKind::ChannelBind { .. } => {
                    self.record_peer_failure(tx.kind, now);
                }
                RequestKind::Close => {
                    self.finish_close();
                    return Ok(());
                }
            }
        }

        for tx in self.pending.values_mut() {
            if tx.next_retransmit.is_some_and(|when| now >= when) {
                self.outbox.push_back(tx.wire.clone());
                self.counters.retransmits += 1;
                tx.retransmit_delay *= 2;
                let next = now + tx.retransmit_delay;
                tx.next_retransmit = (next < tx.deadline).then_some(next);
            }
        }

        if matches!(self.state, TurnState::Allocated { .. }) {
            if self.refresh_at.is_some_and(|when| now >= when) {
                self.refresh_at = None;
                self.send_request(RequestKind::Refresh, true, false, now);
            }

            let due_perms: Vec<IpAddr> = self
                .permissions
                .iter()
                .filter_map(|(ip, perm)| {
                    (!perm.in_flight && perm.refresh_at.is_some_and(|when| now >= when))
                        .then_some(*ip)
                })
                .collect();
            for ip in due_perms {
                if let Some(perm) = self.permissions.get_mut(&ip) {
                    perm.in_flight = true;
                    perm.refresh_at = None;
                }
                self.send_request(RequestKind::CreatePermission(ip), true, false, now);
            }

            let due_channels: Vec<(SocketAddr, u16)> = self
                .channels
                .iter()
                .filter_map(|(peer, ch)| {
                    (!ch.in_flight && ch.refresh_at.is_some_and(|when| now >= when))
                        .then_some((*peer, ch.channel))
                })
                .collect();
            for (peer, channel) in due_channels {
                if let Some(ch) = self.channels.get_mut(&peer) {
                    ch.in_flight = true;
                    ch.refresh_at = None;
                }
                self.send_request(RequestKind::ChannelBind { peer, channel }, true, false, now);
            }
        }

        Ok(())
    }

    /// Process one received UDP datagram or framed TLS message.
    pub fn handle_input(
        &mut self,
        bytes: &[u8],
        now: Instant,
    ) -> Result<Vec<TurnEvent>, MediaError> {
        if matches!(self.state, TurnState::Closed | TurnState::Failed) || bytes.is_empty() {
            return Ok(Vec::new());
        }

        if stun::is_stun(bytes) {
            let Ok(msg) = Message::decode(bytes) else {
                return Ok(Vec::new());
            };
            return self.handle_stun(msg, bytes, now);
        }

        if (bytes[0] >> 6) == 0b01 {
            if !matches!(self.state, TurnState::Allocated { .. }) {
                return Ok(Vec::new());
            }
            let Ok(frame) = ChannelData::decode(bytes) else {
                return Ok(Vec::new());
            };
            if let Some(&peer) = self.channel_to_peer.get(&frame.channel) {
                self.counters.data_received += 1;
                return Ok(vec![TurnEvent::Data {
                    peer,
                    data: frame.data.to_vec(),
                }]);
            }
        }

        Ok(Vec::new())
    }

    /// Request a permission and channel bind for an IPv4 peer.
    ///
    /// This method ignores IPv6 peers and duplicate addresses. Before
    /// `Allocated`, it queues the peer until the allocation succeeds.
    pub fn add_peer(&mut self, peer: SocketAddr, now: Instant) {
        if !peer.is_ipv4()
            || matches!(
                self.state,
                TurnState::Closing | TurnState::Closed | TurnState::Failed
            )
        {
            return;
        }
        if !self.peers.insert(peer) {
            return;
        }
        if matches!(self.state, TurnState::Allocated { .. }) {
            self.start_peer(peer, now);
        } else {
            self.queued_peers.push_back(peer);
        }
    }

    /// Queue relayed data for a peer.
    ///
    /// Before a channel is ready, this method sends a `Send` indication. After
    /// the channel is ready, it sends `ChannelData` (padded on TLS). Before
    /// `Allocated`, it drops the data.
    pub fn send_to(&mut self, peer: SocketAddr, data: &[u8]) {
        if !matches!(self.state, TurnState::Allocated { .. }) || !peer.is_ipv4() {
            return;
        }

        if let Some(ch) = self.channels.get(&peer)
            && ch.ready
        {
            let pad = self.config.transport == TurnTransport::Tls;
            let frame = ChannelData::encode(ch.channel, data, pad);
            self.outbox.push_back(frame);
            self.counters.channel_data_sent += 1;
            return;
        }

        let mut msg = Message::new(Method::Send, Class::Indication, self.rng.next_id());
        msg.attributes.push(Attribute::XorPeerAddress(peer));
        msg.attributes.push(Attribute::Data(data.to_vec()));
        self.outbox.push_back(msg.encode(None));
        self.counters.send_indications += 1;
    }

    /// Start a clean close with a `Refresh` request of lifetime zero.
    pub fn close(&mut self, now: Instant) {
        match self.state {
            TurnState::Closing | TurnState::Closed | TurnState::Failed => {}
            TurnState::Allocating => {
                self.finish_close();
            }
            TurnState::Allocated { .. } => {
                self.pending.clear();
                self.refresh_at = None;
                self.queued_peers.clear();
                for perm in self.permissions.values_mut() {
                    perm.refresh_at = None;
                    perm.in_flight = false;
                }
                for ch in self.channels.values_mut() {
                    ch.refresh_at = None;
                    ch.in_flight = false;
                }
                self.state = TurnState::Closing;
                self.close_deadline = Some(now + CLOSE_TIMEOUT);
                self.send_request(RequestKind::Close, true, false, now);
            }
        }
    }

    /// Return a copy of the current counters.
    pub fn counters(&self) -> TurnCounters {
        self.counters
    }

    fn handle_stun(
        &mut self,
        msg: Message,
        raw: &[u8],
        now: Instant,
    ) -> Result<Vec<TurnEvent>, MediaError> {
        match msg.class {
            Class::Indication => {
                if msg.method == Method::Data
                    && matches!(self.state, TurnState::Allocated { .. })
                    && let (Some(peer), Some(data)) = (msg.xor_peer_address(), msg.data())
                {
                    self.counters.data_received += 1;
                    return Ok(vec![TurnEvent::Data {
                        peer,
                        data: data.to_vec(),
                    }]);
                }
                Ok(Vec::new())
            }
            Class::Success | Class::Error => {
                if !self.pending.contains_key(&msg.transaction) {
                    return Ok(Vec::new());
                }
                if msg.message_integrity().is_some() {
                    let Some(creds) = &self.credentials else {
                        return Ok(Vec::new());
                    };
                    if !Message::check_integrity(raw, &creds.key) {
                        return Ok(Vec::new());
                    }
                }
                let tx = self
                    .pending
                    .remove(&msg.transaction)
                    .expect("transaction checked above");
                if msg.class == Class::Success {
                    self.handle_success(tx, &msg, now)
                } else {
                    self.handle_error(tx, &msg, now)
                }
            }
            Class::Request => Ok(Vec::new()),
        }
    }

    fn handle_success(
        &mut self,
        tx: PendingTx,
        msg: &Message,
        now: Instant,
    ) -> Result<Vec<TurnEvent>, MediaError> {
        match tx.kind {
            RequestKind::Allocate => {
                let Some(relay) = msg.xor_relayed_address() else {
                    return Err(self.fail(
                        MediaErrorKind::Protocol,
                        "TURN Allocate answer has no relayed address",
                    ));
                };
                let mapped = msg.xor_mapped_address();
                let lifetime_secs = msg.lifetime().unwrap_or(ALLOCATE_LIFETIME_SECS);
                let lifetime = Duration::from_secs(u64::from(lifetime_secs));

                self.state = TurnState::Allocated { relay, mapped };
                self.refresh_at = Some(now + refresh_delay(lifetime));

                while let Some(peer) = self.queued_peers.pop_front() {
                    self.start_peer(peer, now);
                }

                Ok(vec![TurnEvent::Allocated {
                    relay,
                    mapped,
                    lifetime,
                }])
            }
            RequestKind::Refresh => {
                self.counters.refreshes += 1;
                let lifetime_secs = msg.lifetime().unwrap_or(ALLOCATE_LIFETIME_SECS);
                let lifetime = Duration::from_secs(u64::from(lifetime_secs));
                if lifetime.is_zero() {
                    self.finish_close();
                    return Ok(vec![TurnEvent::Closed]);
                }
                self.refresh_at = Some(now + refresh_delay(lifetime));
                Ok(Vec::new())
            }
            RequestKind::CreatePermission(ip) => {
                self.counters.permissions += 1;
                if let Some(perm) = self.permissions.get_mut(&ip) {
                    perm.ready = true;
                    perm.in_flight = false;
                    perm.refresh_at = Some(now + PERMISSION_REFRESH);
                }

                let matching_peers: Vec<SocketAddr> = self
                    .peers
                    .iter()
                    .copied()
                    .filter(|peer| peer.ip() == ip)
                    .collect();
                for peer in matching_peers {
                    self.start_channel_bind(peer, now);
                }

                Ok(vec![TurnEvent::PermissionReady { peer: ip }])
            }
            RequestKind::ChannelBind { peer, channel } => {
                self.counters.channel_binds += 1;
                if let Some(ch) = self.channels.get_mut(&peer) {
                    ch.ready = true;
                    ch.in_flight = false;
                    ch.refresh_at = Some(now + CHANNEL_REFRESH);
                }
                self.channel_to_peer.insert(channel, peer);
                Ok(vec![TurnEvent::ChannelReady { peer, channel }])
            }
            RequestKind::Close => {
                self.finish_close();
                Ok(vec![TurnEvent::Closed])
            }
        }
    }

    fn handle_error(
        &mut self,
        tx: PendingTx,
        msg: &Message,
        now: Instant,
    ) -> Result<Vec<TurnEvent>, MediaError> {
        let (code, reason) = msg.error_code().unwrap_or((0, ""));

        if code == 438
            && !tx.stale_retried
            && let Some(nonce) = msg.nonce()
            && let Some(creds) = &mut self.credentials
        {
            if let Some(realm) = msg.realm()
                && realm != creds.realm
            {
                creds.realm = realm.to_owned();
                creds.key = long_term_key(
                    &self.config.username,
                    &creds.realm,
                    self.config.password.expose(),
                );
            }
            creds.nonce = nonce.to_owned();
            self.send_request(tx.kind, true, true, now);
            return Ok(Vec::new());
        }

        if matches!(tx.kind, RequestKind::Close) {
            self.finish_close();
            return Ok(vec![TurnEvent::Closed]);
        }

        if matches!(
            tx.kind,
            RequestKind::CreatePermission(_) | RequestKind::ChannelBind { .. }
        ) {
            self.record_peer_failure(tx.kind, now);
            return Ok(Vec::new());
        }

        if code == 401 {
            if !tx.authenticated && matches!(tx.kind, RequestKind::Allocate) {
                let (Some(realm), Some(nonce)) = (msg.realm(), msg.nonce()) else {
                    return Err(self.fail(
                        MediaErrorKind::Unavailable,
                        "TURN 401 answer has no realm or nonce",
                    ));
                };
                let key =
                    long_term_key(&self.config.username, realm, self.config.password.expose());
                self.credentials = Some(Credentials {
                    realm: realm.to_owned(),
                    nonce: nonce.to_owned(),
                    key,
                });
                self.send_request(RequestKind::Allocate, true, false, now);
                return Ok(Vec::new());
            }
            return Err(self.fail(
                MediaErrorKind::TurnAuth,
                "TURN server refused the credentials",
            ));
        }

        let text = if reason.is_empty() {
            format!("TURN error {code}")
        } else {
            format!("TURN error {code}: {reason}")
        };
        Err(self.fail(MediaErrorKind::Unavailable, text))
    }

    fn start_peer(&mut self, peer: SocketAddr, now: Instant) {
        let ip = peer.ip();
        if let Some(perm) = self.permissions.get(&ip) {
            if perm.ready {
                self.start_channel_bind(peer, now);
            }
            return;
        }
        self.permissions.insert(
            ip,
            PermissionState {
                ready: false,
                in_flight: true,
                refresh_at: None,
            },
        );
        self.send_request(RequestKind::CreatePermission(ip), true, false, now);
    }

    fn start_channel_bind(&mut self, peer: SocketAddr, now: Instant) {
        if self.channels.contains_key(&peer) {
            return;
        }
        if self.next_channel > LAST_CHANNEL {
            self.counters.peer_failures += 1;
            return;
        }
        let channel = self.next_channel;
        self.next_channel += 1;
        self.channels.insert(
            peer,
            ChannelState {
                channel,
                ready: false,
                in_flight: true,
                refresh_at: None,
            },
        );
        self.send_request(RequestKind::ChannelBind { peer, channel }, true, false, now);
    }

    fn record_peer_failure(&mut self, kind: RequestKind, now: Instant) {
        self.counters.peer_failures += 1;
        match kind {
            RequestKind::CreatePermission(ip) => {
                if let Some(perm) = self.permissions.get_mut(&ip) {
                    perm.in_flight = false;
                    perm.refresh_at = Some(now + PERMISSION_REFRESH);
                }
            }
            RequestKind::ChannelBind { peer, .. } => {
                if let Some(ch) = self.channels.get_mut(&peer) {
                    ch.in_flight = false;
                    ch.refresh_at = Some(now + CHANNEL_REFRESH);
                }
            }
            _ => {}
        }
    }

    fn send_request(
        &mut self,
        kind: RequestKind,
        authenticated: bool,
        stale_retried: bool,
        now: Instant,
    ) {
        let tx_id = self.rng.next_id();
        let method = match kind {
            RequestKind::Allocate => Method::Allocate,
            RequestKind::Refresh | RequestKind::Close => Method::Refresh,
            RequestKind::CreatePermission(_) => Method::CreatePermission,
            RequestKind::ChannelBind { .. } => Method::ChannelBind,
        };
        let mut msg = Message::new(method, Class::Request, tx_id);

        match kind {
            RequestKind::Allocate => {
                msg.attributes
                    .push(Attribute::RequestedTransport(REQUESTED_TRANSPORT_UDP));
                msg.attributes
                    .push(Attribute::Lifetime(ALLOCATE_LIFETIME_SECS));
                if !self.config.software.is_empty() {
                    msg.attributes
                        .push(Attribute::Software(self.config.software.to_owned()));
                }
            }
            RequestKind::Refresh => {
                msg.attributes
                    .push(Attribute::Lifetime(ALLOCATE_LIFETIME_SECS));
                if !self.config.software.is_empty() {
                    msg.attributes
                        .push(Attribute::Software(self.config.software.to_owned()));
                }
            }
            RequestKind::CreatePermission(ip) => {
                msg.attributes
                    .push(Attribute::XorPeerAddress(SocketAddr::new(ip, 0)));
            }
            RequestKind::ChannelBind { peer, channel } => {
                msg.attributes.push(Attribute::ChannelNumber(channel));
                msg.attributes.push(Attribute::XorPeerAddress(peer));
            }
            RequestKind::Close => {
                msg.attributes.push(Attribute::Lifetime(0));
            }
        }

        let wire = if authenticated {
            let creds = self
                .credentials
                .as_ref()
                .expect("credentials exist for authenticated request");
            msg.attributes
                .push(Attribute::Username(self.config.username.clone()));
            msg.attributes.push(Attribute::Realm(creds.realm.clone()));
            msg.attributes.push(Attribute::Nonce(creds.nonce.clone()));
            msg.encode(Some(&creds.key))
        } else {
            msg.encode(None)
        };

        let timeout = if matches!(kind, RequestKind::Close) {
            CLOSE_TIMEOUT
        } else {
            self.config.request_timeout
        };
        let deadline = now + timeout;
        let next_retransmit = match self.config.transport {
            TurnTransport::Udp if UDP_INITIAL_RTO < timeout => Some(now + UDP_INITIAL_RTO),
            _ => None,
        };

        self.outbox.push_back(wire.clone());
        self.counters.requests += 1;
        self.pending.insert(
            tx_id,
            PendingTx {
                kind,
                wire,
                authenticated,
                stale_retried,
                next_retransmit,
                retransmit_delay: UDP_INITIAL_RTO,
                deadline,
            },
        );
    }

    fn finish_close(&mut self) {
        self.state = TurnState::Closed;
        self.pending.clear();
        self.refresh_at = None;
        self.close_deadline = None;
        self.queued_peers.clear();
        self.permissions.clear();
        self.channels.clear();
        self.channel_to_peer.clear();
    }

    fn fail(&mut self, kind: MediaErrorKind, message: impl Into<String>) -> MediaError {
        self.state = TurnState::Failed;
        self.pending.clear();
        self.refresh_at = None;
        self.close_deadline = None;
        self.queued_peers.clear();
        self.permissions.clear();
        self.channels.clear();
        self.channel_to_peer.clear();
        MediaError::new(kind, Stage::Turn, message)
    }
}

fn refresh_delay(lifetime: Duration) -> Duration {
    if lifetime < MIN_MARGIN_LIFETIME {
        lifetime / 2
    } else {
        lifetime - REFRESH_MARGIN
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::time::{Duration, Instant};

    use super::{TurnClient, TurnConfig, TurnEvent, TurnState};
    use crate::error::{MediaErrorKind, Stage};
    use crate::params::TurnTransport;
    use crate::secret::MediaSecret;
    use crate::stun::{Attribute, ChannelData, Class, Message, Method, long_term_key};

    const REALM: &str = "example.org";
    const USER: &str = "alice";
    const PASS: &str = "secret";
    const NONCE_1: &str = "nonce-1";
    const NONCE_2: &str = "nonce-2";

    fn relay_addr() -> SocketAddr {
        SocketAddr::from((Ipv4Addr::new(192, 0, 2, 10), 40000))
    }

    fn mapped_addr() -> SocketAddr {
        SocketAddr::from((Ipv4Addr::new(198, 51, 100, 5), 50000))
    }

    fn peer_addr() -> SocketAddr {
        SocketAddr::from((Ipv4Addr::new(203, 0, 113, 9), 12345))
    }

    fn key() -> [u8; 16] {
        long_term_key(USER, REALM, PASS)
    }

    fn config(transport: TurnTransport) -> TurnConfig {
        TurnConfig {
            transport,
            username: USER.to_owned(),
            password: MediaSecret::new(PASS),
            software: "roku-vision",
            request_timeout: Duration::from_secs(5),
        }
    }

    fn challenge_401(req: &Message, nonce: &str) -> Vec<u8> {
        let mut resp = Message::new(req.method, Class::Error, req.transaction);
        resp.attributes.push(Attribute::ErrorCode {
            code: 401,
            reason: "Unauthorized".to_owned(),
        });
        resp.attributes.push(Attribute::Realm(REALM.to_owned()));
        resp.attributes.push(Attribute::Nonce(nonce.to_owned()));
        resp.encode(None)
    }

    fn error_resp(
        req: &Message,
        code: u16,
        reason: &str,
        nonce: Option<&str>,
        sign: bool,
    ) -> Vec<u8> {
        let mut resp = Message::new(req.method, Class::Error, req.transaction);
        resp.attributes.push(Attribute::ErrorCode {
            code,
            reason: reason.to_owned(),
        });
        if let Some(nonce) = nonce {
            resp.attributes.push(Attribute::Realm(REALM.to_owned()));
            resp.attributes.push(Attribute::Nonce(nonce.to_owned()));
        }
        let k = key();
        resp.encode(sign.then_some(k.as_slice()))
    }

    fn allocate_ok(req: &Message, lifetime: u32) -> Vec<u8> {
        let mut resp = Message::new(Method::Allocate, Class::Success, req.transaction);
        resp.attributes
            .push(Attribute::XorRelayedAddress(relay_addr()));
        resp.attributes
            .push(Attribute::XorMappedAddress(mapped_addr()));
        resp.attributes.push(Attribute::Lifetime(lifetime));
        resp.encode(Some(&key()))
    }

    fn refresh_ok(req: &Message, lifetime: u32) -> Vec<u8> {
        let mut resp = Message::new(Method::Refresh, Class::Success, req.transaction);
        resp.attributes.push(Attribute::Lifetime(lifetime));
        resp.encode(Some(&key()))
    }

    fn empty_ok(req: &Message) -> Vec<u8> {
        Message::new(req.method, Class::Success, req.transaction).encode(Some(&key()))
    }

    fn allocate_client(transport: TurnTransport, lifetime: u32, now: Instant) -> TurnClient {
        let mut client = TurnClient::with_rng(config(transport), now, 1);
        let first_raw = client.poll_transmit().expect("initial Allocate");
        let first = Message::decode(&first_raw).unwrap();
        let events = client
            .handle_input(&challenge_401(&first, NONCE_1), now)
            .unwrap();
        assert!(events.is_empty());

        let second_raw = client.poll_transmit().expect("authenticated Allocate");
        let second = Message::decode(&second_raw).unwrap();
        let events = client
            .handle_input(&allocate_ok(&second, lifetime), now)
            .unwrap();
        assert_eq!(
            events,
            vec![TurnEvent::Allocated {
                relay: relay_addr(),
                mapped: Some(mapped_addr()),
                lifetime: Duration::from_secs(u64::from(lifetime)),
            }]
        );
        client
    }

    #[test]
    fn allocate_with_401_challenge_and_success() {
        let now = Instant::now();
        let mut client = TurnClient::with_rng(config(TurnTransport::Udp), now, 42);
        assert_eq!(client.state(), &TurnState::Allocating);
        assert_eq!(client.relay_addr(), None);

        let first_raw = client.poll_transmit().expect("first Allocate");
        let first = Message::decode(&first_raw).unwrap();
        assert_eq!(first.method, Method::Allocate);
        assert_eq!(first.requested_transport(), Some(17));
        assert_eq!(first.lifetime(), Some(600));
        assert_eq!(first.software(), Some("roku-vision"));
        assert_eq!(first.username(), None);
        assert_eq!(first.message_integrity(), None);

        client
            .handle_input(&challenge_401(&first, NONCE_1), now)
            .unwrap();

        let second_raw = client.poll_transmit().expect("second Allocate");
        let second = Message::decode(&second_raw).unwrap();
        assert_ne!(second.transaction, first.transaction);
        assert_eq!(second.username(), Some(USER));
        assert_eq!(second.realm(), Some(REALM));
        assert_eq!(second.nonce(), Some(NONCE_1));
        assert!(Message::check_integrity(&second_raw, &key()));

        let events = client
            .handle_input(&allocate_ok(&second, 600), now)
            .unwrap();
        assert_eq!(
            events,
            vec![TurnEvent::Allocated {
                relay: relay_addr(),
                mapped: Some(mapped_addr()),
                lifetime: Duration::from_secs(600),
            }]
        );
        assert_eq!(client.relay_addr(), Some(relay_addr()));
        assert_eq!(
            client.state(),
            &TurnState::Allocated {
                relay: relay_addr(),
                mapped: Some(mapped_addr()),
            }
        );
    }

    #[test]
    fn rejected_credentials_give_turn_auth() {
        let now = Instant::now();
        let mut client = TurnClient::with_rng(config(TurnTransport::Udp), now, 2);
        let first = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        client
            .handle_input(&challenge_401(&first, NONCE_1), now)
            .unwrap();
        let second = Message::decode(&client.poll_transmit().unwrap()).unwrap();

        let err = client
            .handle_input(&challenge_401(&second, NONCE_1), now)
            .expect_err("TurnAuth");
        assert_eq!(err.kind(), MediaErrorKind::TurnAuth);
        assert_eq!(err.stage(), Stage::Turn);
        assert_eq!(client.state(), &TurnState::Failed);
        assert_eq!(client.poll_timeout(), None);
        assert_eq!(client.poll_transmit(), None);
    }

    #[test]
    fn stale_nonce_438_retries_once_and_second_fails() {
        let now = Instant::now();
        let mut client = TurnClient::with_rng(config(TurnTransport::Udp), now, 3);
        let first = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        client
            .handle_input(&challenge_401(&first, NONCE_1), now)
            .unwrap();
        let second = Message::decode(&client.poll_transmit().unwrap()).unwrap();

        let events = client
            .handle_input(
                &error_resp(&second, 438, "Stale Nonce", Some(NONCE_2), false),
                now,
            )
            .unwrap();
        assert!(events.is_empty());

        let third = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        assert_ne!(third.transaction, second.transaction);
        assert_eq!(third.nonce(), Some(NONCE_2));

        let err = client
            .handle_input(
                &error_resp(&third, 438, "Stale Nonce", Some("nonce-3"), false),
                now,
            )
            .expect_err("second 438 fails");
        assert_eq!(err.kind(), MediaErrorKind::Unavailable);
        assert_eq!(err.stage(), Stage::Turn);
        assert!(err.message().contains("438"));
        assert_eq!(client.state(), &TurnState::Failed);
    }

    #[test]
    fn udp_retransmit_schedule_and_timeout() {
        let t0 = Instant::now();
        let mut client = TurnClient::with_rng(config(TurnTransport::Udp), t0, 4);
        assert!(client.poll_transmit().is_some());
        assert!(client.poll_transmit().is_none());

        let expected_offsets_ms = [250, 750, 1750, 3750];
        for (idx, offset) in expected_offsets_ms.iter().enumerate() {
            let expected = t0 + Duration::from_millis(*offset);
            assert_eq!(client.poll_timeout(), Some(expected), "retransmit {idx}");
            client.handle_timeout(expected).unwrap();
            assert!(client.poll_transmit().is_some(), "packet {idx}");
            assert!(client.poll_transmit().is_none());
        }
        assert_eq!(client.counters().retransmits, 4);

        let deadline = t0 + Duration::from_secs(5);
        assert_eq!(client.poll_timeout(), Some(deadline));
        let err = client.handle_timeout(deadline).expect_err("timeout");
        assert_eq!(err.kind(), MediaErrorKind::Timeout);
        assert_eq!(err.stage(), Stage::Turn);
        assert_eq!(client.state(), &TurnState::Failed);
    }

    #[test]
    fn tls_does_not_retransmit_before_timeout() {
        let t0 = Instant::now();
        let mut client = TurnClient::with_rng(config(TurnTransport::Tls), t0, 5);
        assert!(client.poll_transmit().is_some());

        let deadline = t0 + Duration::from_secs(5);
        assert_eq!(client.poll_timeout(), Some(deadline));
        client.handle_timeout(t0 + Duration::from_secs(2)).unwrap();
        assert!(client.poll_transmit().is_none());
        assert_eq!(client.counters().retransmits, 0);

        let err = client.handle_timeout(deadline).expect_err("timeout");
        assert_eq!(err.kind(), MediaErrorKind::Timeout);
        assert_eq!(err.stage(), Stage::Turn);
    }

    #[test]
    fn refresh_schedule_for_long_and_short_lifetimes() {
        let t0 = Instant::now();
        let mut long_client = allocate_client(TurnTransport::Udp, 600, t0);
        let t_refresh = t0 + Duration::from_secs(540);
        assert_eq!(long_client.poll_timeout(), Some(t_refresh));
        long_client.handle_timeout(t_refresh).unwrap();
        let req = Message::decode(&long_client.poll_transmit().unwrap()).unwrap();
        assert_eq!(req.method, Method::Refresh);
        assert_eq!(req.lifetime(), Some(600));
        long_client
            .handle_input(&refresh_ok(&req, 600), t_refresh)
            .unwrap();
        assert_eq!(long_client.counters().refreshes, 1);

        let mut short_client = allocate_client(TurnTransport::Udp, 60, t0);
        assert_eq!(
            short_client.poll_timeout(),
            Some(t0 + Duration::from_secs(30))
        );
        short_client
            .handle_timeout(t0 + Duration::from_secs(30))
            .unwrap();
        let req = Message::decode(&short_client.poll_transmit().unwrap()).unwrap();
        assert_eq!(req.method, Method::Refresh);
    }

    #[test]
    fn peer_permission_channel_bind_and_data_flow() {
        let t0 = Instant::now();
        for transport in [TurnTransport::Udp, TurnTransport::Tls] {
            let mut client = allocate_client(transport, 600, t0);
            let peer = peer_addr();

            // IPv6 peers are ignored.
            client.add_peer(SocketAddr::from((Ipv6Addr::LOCALHOST, 9000)), t0);
            assert!(client.poll_transmit().is_none());

            // Send before channel ready uses Send indication with no MESSAGE-INTEGRITY.
            client.send_to(peer, b"abc");
            let ind_raw = client.poll_transmit().expect("Send indication");
            let ind = Message::decode(&ind_raw).unwrap();
            assert_eq!(ind.method, Method::Send);
            assert_eq!(ind.class, Class::Indication);
            assert_eq!(ind.xor_peer_address(), Some(peer));
            assert_eq!(ind.data(), Some(b"abc".as_slice()));
            assert_eq!(ind.message_integrity(), None);
            assert_eq!(client.counters().send_indications, 1);

            client.add_peer(peer, t0);
            // Duplicate add_peer does nothing.
            client.add_peer(peer, t0);

            let perm_raw = client.poll_transmit().expect("CreatePermission");
            let perm = Message::decode(&perm_raw).unwrap();
            assert_eq!(perm.method, Method::CreatePermission);
            assert_eq!(perm.xor_peer_address().unwrap().ip(), peer.ip());
            assert!(client.poll_transmit().is_none());

            let events = client.handle_input(&empty_ok(&perm), t0).unwrap();
            assert_eq!(events, vec![TurnEvent::PermissionReady { peer: peer.ip() }]);

            let bind_raw = client.poll_transmit().expect("ChannelBind");
            let bind = Message::decode(&bind_raw).unwrap();
            assert_eq!(bind.method, Method::ChannelBind);
            assert_eq!(bind.channel_number(), Some(0x4000));
            assert_eq!(bind.xor_peer_address(), Some(peer));

            let events = client.handle_input(&empty_ok(&bind), t0).unwrap();
            assert_eq!(
                events,
                vec![TurnEvent::ChannelReady {
                    peer,
                    channel: 0x4000,
                }]
            );

            // Send after channel ready uses ChannelData (padded on TLS, unpadded on UDP).
            client.send_to(peer, b"abc");
            let cd_raw = client.poll_transmit().expect("ChannelData");
            if transport == TurnTransport::Tls {
                assert_eq!(cd_raw.len(), 8);
            } else {
                assert_eq!(cd_raw.len(), 7);
            }
            let cd = ChannelData::decode(&cd_raw).unwrap();
            assert_eq!(cd.channel, 0x4000);
            assert_eq!(cd.data, b"abc");
            assert_eq!(client.counters().channel_data_sent, 1);

            // Data indication and ChannelData in yield Data events.
            let mut data_ind = Message::new(Method::Data, Class::Indication, [8; 12]);
            data_ind.attributes.push(Attribute::XorPeerAddress(peer));
            data_ind.attributes.push(Attribute::Data(b"one".to_vec()));
            let events = client.handle_input(&data_ind.encode(None), t0).unwrap();
            assert_eq!(
                events,
                vec![TurnEvent::Data {
                    peer,
                    data: b"one".to_vec(),
                }]
            );

            let in_cd = ChannelData::encode(0x4000, b"two", transport == TurnTransport::Tls);
            let events = client.handle_input(&in_cd, t0).unwrap();
            assert_eq!(
                events,
                vec![TurnEvent::Data {
                    peer,
                    data: b"two".to_vec(),
                }]
            );
            assert_eq!(client.counters().data_received, 2);
        }
    }

    #[test]
    fn queued_peer_before_allocated_and_dropped_send() {
        let t0 = Instant::now();
        let mut client = TurnClient::with_rng(config(TurnTransport::Udp), t0, 6);
        let peer = peer_addr();
        client.add_peer(peer, t0);
        client.send_to(peer, b"ignored");

        let first = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        assert_eq!(first.method, Method::Allocate);
        assert!(client.poll_transmit().is_none());

        client
            .handle_input(&challenge_401(&first, NONCE_1), t0)
            .unwrap();
        let second = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        client.handle_input(&allocate_ok(&second, 600), t0).unwrap();

        let perm = Message::decode(&client.poll_transmit().expect("queued perm")).unwrap();
        assert_eq!(perm.method, Method::CreatePermission);
    }

    #[test]
    fn unknown_channel_unknown_transaction_and_bad_integrity_are_dropped() {
        let t0 = Instant::now();
        let mut client = allocate_client(TurnTransport::Udp, 600, t0);

        let unknown_cd = ChannelData::encode(0x4099, b"drop", false);
        assert!(client.handle_input(&unknown_cd, t0).unwrap().is_empty());

        let unknown_tx =
            Message::new(Method::Refresh, Class::Success, [0x77; 12]).encode(Some(&key()));
        assert!(client.handle_input(&unknown_tx, t0).unwrap().is_empty());

        // Trigger CreatePermission, then send an answer signed with the wrong key.
        client.add_peer(peer_addr(), t0);
        let perm = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        let bad_resp = Message::new(Method::CreatePermission, Class::Success, perm.transaction)
            .encode(Some(b"wrong-key-123456"));
        assert!(client.handle_input(&bad_resp, t0).unwrap().is_empty());
        assert_eq!(client.counters().permissions, 0);

        // The real answer still matches the pending transaction.
        let events = client.handle_input(&empty_ok(&perm), t0).unwrap();
        assert_eq!(
            events,
            vec![TurnEvent::PermissionReady {
                peer: IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9)),
            }]
        );
    }

    #[test]
    fn permission_and_channel_refresh_timers() {
        let t0 = Instant::now();
        let mut client = allocate_client(TurnTransport::Udp, 1000, t0);
        let peer = peer_addr();
        client.add_peer(peer, t0);

        let perm = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        client.handle_input(&empty_ok(&perm), t0).unwrap();
        let bind = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        client.handle_input(&empty_ok(&bind), t0).unwrap();

        let t_perm = t0 + Duration::from_secs(240);
        assert_eq!(client.poll_timeout(), Some(t_perm));
        client.handle_timeout(t_perm).unwrap();
        let perm2 = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        assert_eq!(perm2.method, Method::CreatePermission);
        client.handle_input(&empty_ok(&perm2), t_perm).unwrap();

        // Next permission refresh is at 480 s.
        let t_perm2 = t_perm + Duration::from_secs(240);
        assert_eq!(client.poll_timeout(), Some(t_perm2));
        client.handle_timeout(t_perm2).unwrap();
        let perm3 = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        client.handle_input(&empty_ok(&perm3), t_perm2).unwrap();

        // Channel refresh is at 540 s.
        let t_chan = t0 + Duration::from_secs(540);
        assert_eq!(client.poll_timeout(), Some(t_chan));
        client.handle_timeout(t_chan).unwrap();
        let bind2 = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        assert_eq!(bind2.method, Method::ChannelBind);
        assert_eq!(bind2.channel_number(), Some(0x4000));
    }

    #[test]
    fn close_reaches_closed_on_answer_and_on_timeout() {
        let t0 = Instant::now();
        let mut c1 = allocate_client(TurnTransport::Udp, 600, t0);
        c1.close(t0);
        assert_eq!(c1.state(), &TurnState::Closing);
        let req = Message::decode(&c1.poll_transmit().unwrap()).unwrap();
        assert_eq!(req.method, Method::Refresh);
        assert_eq!(req.lifetime(), Some(0));
        let events = c1.handle_input(&refresh_ok(&req, 0), t0).unwrap();
        assert_eq!(events, vec![TurnEvent::Closed]);
        assert_eq!(c1.state(), &TurnState::Closed);
        assert_eq!(c1.poll_timeout(), None);

        let mut c2 = allocate_client(TurnTransport::Tls, 600, t0);
        c2.close(t0);
        assert_eq!(c2.state(), &TurnState::Closing);
        assert!(c2.poll_transmit().is_some());
        let deadline = t0 + Duration::from_millis(500);
        assert_eq!(c2.poll_timeout(), Some(deadline));
        c2.handle_timeout(deadline).unwrap();
        assert_eq!(c2.state(), &TurnState::Closed);
        assert_eq!(c2.poll_timeout(), None);
    }

    #[test]
    fn failed_create_permission_counts_peer_failures_without_failing_client() {
        let t0 = Instant::now();
        let mut client = allocate_client(TurnTransport::Udp, 600, t0);
        let peer = peer_addr();
        client.add_peer(peer, t0);

        let perm = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        let events = client
            .handle_input(&error_resp(&perm, 403, "Forbidden", None, true), t0)
            .unwrap();
        assert!(events.is_empty());
        assert_eq!(client.counters().peer_failures, 1);
        assert_eq!(client.relay_addr(), Some(relay_addr()));

        let retry_at = t0 + Duration::from_secs(240);
        assert_eq!(client.poll_timeout(), Some(retry_at));
        client.handle_timeout(retry_at).unwrap();
        let retry = Message::decode(&client.poll_transmit().unwrap()).unwrap();
        assert_eq!(retry.method, Method::CreatePermission);
    }
}
