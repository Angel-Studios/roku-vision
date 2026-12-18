//! In-memory state and made-up default data for the RCE stand-in.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tokio::sync::broadcast;

use super::RecordedRequest;
use super::faults::FaultTable;
use crate::media::TurnStandIn;
use crate::media::janus::JanusState;

pub(crate) const DEFAULT_TOKEN: &str = "made-up-token-0000";
pub(crate) const DEFAULT_USER_ID: &str = "00000000-0000-4000-8000-000000000001";
pub(crate) const DEFAULT_USERNAME: &str = "test-user";
pub(crate) const DEFAULT_IDP_ID: &str = "00000000-0000-4000-8000-0000000000aa";
pub(crate) const DEFAULT_USER_EMAIL: &str = "test-user@example.com";
pub(crate) const DEFAULT_ORG_EMAIL: &str = "owner@example.com";
pub(crate) const DEFAULT_CREATED_AT: &str = "2026-01-01T00:00:00Z";
pub(crate) const DEFAULT_STARTED_AT: &str = "2026-01-01T00:00:01Z";
pub(crate) const DEFAULT_RUNNING_AT: &str = "2026-01-01T00:00:05Z";
pub(crate) const DEFAULT_ENDED_AT: &str = "2026-01-01T00:02:05Z";
pub(crate) const DEFAULT_STOP_RUNTIME: i64 = 125;
pub(crate) const MAX_PROJECT_RUNTIME: i64 = 14400;
pub(crate) const DEFAULT_DEV_PASSWORD: &str = "made-up-dev-password";
pub(crate) const DEFAULT_JANUS_ID: u64 = 7;
pub(crate) const DEFAULT_JANUS_PIN: &str = "made-up-pin";
pub(crate) const DEFAULT_JANUS_TOKEN: &str = "made-up-janus-secret";
const DEFAULT_FIRMWARE_ID: &str = "fw-3";
const DEFAULT_FIRMWARE_NAME: &str = "v16.1.4 b1213";

#[derive(Debug, Clone)]
pub(crate) struct MediaInfo {
    pub(crate) turn_udp_url: String,
    pub(crate) turn_tls_url: String,
    pub(crate) turn_username: String,
    pub(crate) turn_password: String,
    pub(crate) janus_token: String,
    pub(crate) janus_pin: String,
    pub(crate) janus_id: u64,
}

pub(crate) struct MediaSlot {
    pub(crate) info: MediaInfo,
    pub(crate) _turn: Arc<TurnStandIn>,
    pub(crate) janus: Arc<JanusState>,
}

impl fmt::Debug for MediaSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaSlot")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

impl Drop for MediaSlot {
    fn drop(&mut self) {
        self.janus.abort_all_tasks();
    }
}

#[derive(Debug, Clone)]
pub(crate) enum StateEvent {
    Message(String),
    Close,
}

#[derive(Debug, Clone)]
pub(crate) struct FirmwareRecord {
    pub(crate) id: &'static str,
    pub(crate) display_name: &'static str,
    pub(crate) device_type: &'static str,
}

impl FirmwareRecord {
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "firmware_version_id": self.id,
            "display_name": self.display_name,
            "device_type": self.device_type,
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SnapshotRecord {
    pub(crate) id: i64,
    pub(crate) name: Option<String>,
    pub(crate) base: bool,
    pub(crate) live: bool,
    pub(crate) created_at: String,
    pub(crate) note: Option<String>,
    pub(crate) parent_id: Option<i64>,
    pub(crate) properties: Option<Map<String, Value>>,
    pub(crate) ready: bool,
    pub(crate) started_at: Option<String>,
    pub(crate) firmware_version_id: Option<String>,
    pub(crate) firmware_version_display_name: Option<String>,
}

impl SnapshotRecord {
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "base": self.base,
            "live": self.live,
            "created_at": self.created_at,
            "note": self.note,
            "parent_id": self.parent_id,
            "properties": self.properties,
            "ready": self.ready,
            "started_at": self.started_at,
            "children": [],
            "firmware_version_id": self.firmware_version_id,
            "firmware_version_display_name": self.firmware_version_display_name,
        })
    }

    pub(crate) fn sort_rank(&self) -> u8 {
        if self.base {
            0
        } else if self.live {
            1
        } else {
            2
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RunRecord {
    pub(crate) instance_id: i64,
    pub(crate) instance_uuid: String,
    pub(crate) creator_id: String,
    pub(crate) creator_username: String,
    pub(crate) created_at: String,
    pub(crate) started_at: Option<String>,
    pub(crate) running_at: Option<String>,
    pub(crate) ended_at: Option<String>,
    pub(crate) max_runtime: i64,
    pub(crate) runtime: i64,
    pub(crate) snapshot_id: i64,
    pub(crate) snapshot_name: Option<String>,
    pub(crate) firmware_version_id: String,
    pub(crate) firmware_version_display_name: Option<String>,
    pub(crate) status: String,
}

impl RunRecord {
    pub(crate) fn to_history_json(&self) -> Value {
        json!({
            "instance_id": self.instance_id,
            "created_at": self.created_at,
            "creator_id": self.creator_id,
            "creator_username": self.creator_username,
            "ended_at": self.ended_at,
            "firmware_version_display_name": self.firmware_version_display_name,
            "firmware_version_id": self.firmware_version_id,
            "max_runtime": self.max_runtime,
            "running_at": self.running_at,
            "runtime": self.runtime,
            "snapshot_id": self.snapshot_id,
            "snapshot_name": self.snapshot_name,
            "started_at": self.started_at,
            "status": self.status,
        })
    }

    pub(crate) fn to_running_device_json(
        &self,
        host_port: &str,
        media: Option<&MediaInfo>,
    ) -> Value {
        let (ice_servers, janus_id, janus_pin, janus_token) = match media {
            Some(info) => (
                json!([
                    {
                        "urls": [info.turn_udp_url, info.turn_tls_url],
                        "username": info.turn_username,
                        "credential": info.turn_password,
                    }
                ]),
                info.janus_id,
                info.janus_pin.as_str(),
                info.janus_token.as_str(),
            ),
            None => (
                json!([
                    {
                        "urls": ["turn:127.0.0.1:3478?transport=udp"],
                        "username": "made-up-turn-user",
                        "credential": "made-up-turn-credential",
                    }
                ]),
                DEFAULT_JANUS_ID,
                DEFAULT_JANUS_PIN,
                DEFAULT_JANUS_TOKEN,
            ),
        };
        json!({
            "id": self.instance_id,
            "instance_uuid": self.instance_uuid,
            "creator_id": self.creator_id,
            "created_at": self.created_at,
            "firmware_version_id": self.firmware_version_id,
            "instance_api_url": format!("{host_port}/instance/{}", self.instance_uuid),
            "janus_ice_servers": ice_servers,
            "janus_id": janus_id,
            "janus_pin": janus_pin,
            "janus_token": janus_token,
            "janus_websocket_url": format!("ws://{host_port}/instance/{}/janus", self.instance_uuid),
            "max_runtime": self.max_runtime,
            "running_at": self.running_at,
            "snapshot_id": self.snapshot_id,
            "snapshot_name": self.snapshot_name,
            "started_at": self.started_at,
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DeviceRecord {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) device_type: String,
    pub(crate) created_at: String,
    pub(crate) status: String,
    pub(crate) stop_in_progress: bool,
    pub(crate) firmware_version_id: String,
    pub(crate) firmware_version_display_name: String,
    pub(crate) last_snapshot_id: Option<i64>,
    pub(crate) last_snapshot_name: Option<String>,
    pub(crate) note: Option<String>,
    pub(crate) properties: Option<Map<String, Value>>,
    pub(crate) current_run: Option<RunRecord>,
    pub(crate) runs: Vec<RunRecord>,
    pub(crate) snapshots: Vec<SnapshotRecord>,
    pub(crate) state_version: i64,
    pub(crate) state_tx: broadcast::Sender<StateEvent>,
    pub(crate) firmware_log_tx: broadcast::Sender<Vec<u8>>,
    pub(crate) port_txs: BTreeMap<u16, broadcast::Sender<Vec<u8>>>,
    pub(crate) instance_ready: bool,
    pub(crate) ecp_refused: bool,
    pub(crate) ecp_limited: bool,
    pub(crate) active_app: Option<String>,
    pub(crate) ecp_launches: Vec<String>,
    pub(crate) key_log: Vec<(String, String)>,
    pub(crate) dev_password: String,
    pub(crate) installed_app: Option<Vec<u8>>,
    pub(crate) sideload_marker: Option<(u16, Vec<u8>)>,
    pub(crate) start_run_hidden: bool,
    pub(crate) media_fields_absent: bool,
    pub(crate) janus_websocket_url_override: Option<String>,
}

impl DeviceRecord {
    pub(crate) fn state_message_json(
        &self,
        host_port: &str,
        media: Option<&MediaInfo>,
        version: i64,
    ) -> String {
        let payload = add_extra(json!({
            "device": self.to_json(host_port, media),
            "state_version": version,
        }));
        serde_json::to_string(&payload).expect("serialize device state message")
    }

    pub(crate) fn broadcast_state(&mut self, host_port: &str, media: Option<&MediaInfo>) {
        self.state_version += 1;
        let msg = self.state_message_json(host_port, media, self.state_version);
        let _ = self.state_tx.send(StateEvent::Message(msg));
    }

    pub(crate) fn finish_run(&mut self) {
        self.stop_in_progress = false;
        self.status = "shutdown".to_owned();
        self.instance_ready = false;
        self.active_app = None;
        self.port_txs.clear();
        if let Some(mut run) = self.current_run.take() {
            run.ended_at = Some(DEFAULT_ENDED_AT.to_owned());
            run.status = "completed".to_owned();
            run.runtime = DEFAULT_STOP_RUNTIME;
            self.runs.insert(0, run);
        }
    }
    pub(crate) fn to_json(&self, host_port: &str, media: Option<&MediaInfo>) -> Value {
        let snapshot_ids: Vec<i64> = self.snapshots.iter().map(|s| s.id).collect();
        let running = if self.start_run_hidden && self.status == "pending" {
            None
        } else {
            self.current_run.as_ref().map(|r| {
                let mut value = r.to_running_device_json(host_port, media);
                if let Some(obj) = value.as_object_mut() {
                    if self.media_fields_absent {
                        obj.remove("janus_token");
                        obj.remove("janus_id");
                        obj.remove("janus_pin");
                        obj.remove("janus_ice_servers");
                    }
                    if let Some(url) = &self.janus_websocket_url_override {
                        obj.insert("janus_websocket_url".to_owned(), Value::String(url.clone()));
                    }
                }
                value
            })
        };
        json!({
            "id": self.id,
            "name": self.name,
            "device_type": self.device_type,
            "created_at": self.created_at,
            "status": self.status,
            "account_name": Value::Null,
            "firmware_version_display_name": self.firmware_version_display_name,
            "firmware_version_id": self.firmware_version_id,
            "last_snapshot_id": self.last_snapshot_id,
            "last_snapshot_name": self.last_snapshot_name,
            "note": self.note,
            "properties": self.properties,
            "running_device": running,
            "serial_number": format!("SN-TEST-{}", self.id),
            "snapshots": snapshot_ids,
        })
    }
}

#[derive(Debug)]
pub(crate) struct StandInState {
    pub(crate) host_port: String,
    next_device_id: i64,
    next_snapshot_id: i64,
    next_run_id: i64,
    pub(crate) devices: Vec<DeviceRecord>,
    pub(crate) firmware: Vec<FirmwareRecord>,
    pub(crate) faults: FaultTable,
    pub(crate) requests: Vec<RecordedRequest>,
    pub(crate) guide_sideload_route: bool,
    pub(crate) start_run_hidden: bool,
    pub(crate) accepted_tokens: Vec<String>,
    pub(crate) media: Option<MediaSlot>,
}

impl StandInState {
    pub(crate) fn new(host_port: String) -> Self {
        Self {
            host_port,
            next_device_id: 101,
            next_snapshot_id: 1001,
            next_run_id: 5001,
            devices: Vec::new(),
            firmware: vec![
                FirmwareRecord {
                    id: "fw-1",
                    display_name: "v15.1.0 b5000",
                    device_type: "stb",
                },
                FirmwareRecord {
                    id: "fw-2",
                    display_name: "v16.1.4 b900",
                    device_type: "stb",
                },
                FirmwareRecord {
                    id: "fw-3",
                    display_name: "v16.1.4 b1213",
                    device_type: "stb",
                },
                FirmwareRecord {
                    id: "fw-4",
                    display_name: "v16.1.4 b1213",
                    device_type: "tv",
                },
            ],
            faults: FaultTable::default(),
            requests: Vec::new(),
            guide_sideload_route: true,
            start_run_hidden: false,
            accepted_tokens: vec![DEFAULT_TOKEN.to_owned()],
            media: None,
        }
    }

    pub(crate) fn media_info(&self) -> Option<MediaInfo> {
        self.media.as_ref().map(|slot| slot.info.clone())
    }

    pub(crate) fn accepts_bearer(&self, header: Option<&str>) -> bool {
        let Some(token) = header.and_then(|value| value.strip_prefix("Bearer ")) else {
            return false;
        };
        self.accepted_tokens
            .iter()
            .any(|accepted| accepted == token)
    }

    pub(crate) fn alloc_run_id(&mut self) -> (i64, String) {
        let id = self.next_run_id;
        self.next_run_id += 1;
        let uuid = format!("00000000-0000-4000-9000-{id:012}");
        (id, uuid)
    }

    pub(crate) fn alloc_snapshot_id(&mut self) -> i64 {
        let id = self.next_snapshot_id;
        self.next_snapshot_id += 1;
        id
    }

    pub(crate) fn add_device(
        &mut self,
        name: &str,
        device_type: &str,
        note: Option<String>,
        properties: Option<Map<String, Value>>,
    ) -> i64 {
        let id = self.next_device_id;
        self.next_device_id += 1;

        let base_id = self.alloc_snapshot_id();
        let live_id = self.alloc_snapshot_id();

        let base = SnapshotRecord {
            id: base_id,
            name: Some("Base".to_owned()),
            base: true,
            live: false,
            created_at: DEFAULT_CREATED_AT.to_owned(),
            note: None,
            parent_id: None,
            properties: None,
            ready: true,
            started_at: None,
            firmware_version_id: Some(DEFAULT_FIRMWARE_ID.to_owned()),
            firmware_version_display_name: Some(DEFAULT_FIRMWARE_NAME.to_owned()),
        };
        let live = SnapshotRecord {
            id: live_id,
            name: Some("Live".to_owned()),
            base: false,
            live: true,
            created_at: DEFAULT_CREATED_AT.to_owned(),
            note: None,
            parent_id: Some(base_id),
            properties: None,
            ready: true,
            started_at: None,
            firmware_version_id: Some(DEFAULT_FIRMWARE_ID.to_owned()),
            firmware_version_display_name: Some(DEFAULT_FIRMWARE_NAME.to_owned()),
        };

        self.devices.push(DeviceRecord {
            id,
            name: name.to_owned(),
            device_type: device_type.to_owned(),
            created_at: DEFAULT_CREATED_AT.to_owned(),
            status: "shutdown".to_owned(),
            stop_in_progress: false,
            firmware_version_id: DEFAULT_FIRMWARE_ID.to_owned(),
            firmware_version_display_name: DEFAULT_FIRMWARE_NAME.to_owned(),
            last_snapshot_id: Some(live_id),
            last_snapshot_name: Some("Live".to_owned()),
            note,
            properties,
            current_run: None,
            runs: Vec::new(),
            snapshots: vec![base, live],
            state_version: 1,
            state_tx: broadcast::channel(64).0,
            firmware_log_tx: broadcast::channel(64).0,
            port_txs: BTreeMap::new(),
            instance_ready: false,
            ecp_refused: false,
            ecp_limited: false,
            active_app: None,
            ecp_launches: Vec::new(),
            key_log: Vec::new(),
            dev_password: DEFAULT_DEV_PASSWORD.to_owned(),
            installed_app: None,
            sideload_marker: None,
            start_run_hidden: self.start_run_hidden,
            media_fields_absent: false,
            janus_websocket_url_override: None,
        });
        id
    }

    pub(crate) fn add_snapshot(
        &mut self,
        device_id: i64,
        name: String,
        note: Option<String>,
        parent_id: Option<i64>,
        properties: Option<Map<String, Value>>,
    ) -> Option<SnapshotRecord> {
        let id = self.alloc_snapshot_id();
        let device = self.devices.iter_mut().find(|d| d.id == device_id)?;
        let snapshot = SnapshotRecord {
            id,
            name: Some(name),
            base: false,
            live: false,
            created_at: DEFAULT_CREATED_AT.to_owned(),
            note,
            parent_id,
            properties,
            ready: true,
            started_at: None,
            firmware_version_id: Some(device.firmware_version_id.clone()),
            firmware_version_display_name: Some(device.firmware_version_display_name.clone()),
        };
        device.snapshots.push(snapshot.clone());
        Some(snapshot)
    }

    pub(crate) fn set_snapshot_ready(&mut self, device_id: i64, snapshot_id: i64, ready: bool) {
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        let snapshot = device
            .snapshots
            .iter_mut()
            .find(|s| s.id == snapshot_id)
            .expect("snapshot exists");
        snapshot.ready = ready;
    }

    pub(crate) fn advance(&mut self, device_id: i64) -> String {
        let host_port = self.host_port.clone();
        let media = self.media_info();
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        let mut changed = false;
        if device.stop_in_progress {
            device.finish_run();
            changed = true;
        } else if device.status == "pending" {
            device.status = "running".to_owned();
            device.instance_ready = false;
            if let Some(run) = device.current_run.as_mut() {
                run.status = "running".to_owned();
                run.running_at = Some(DEFAULT_RUNNING_AT.to_owned());
            }
            changed = true;
        }
        if changed {
            device.broadcast_state(&host_port, media.as_ref());
        }
        device.status.clone()
    }

    pub(crate) fn end_run(&mut self, device_id: i64) {
        let host_port = self.host_port.clone();
        let media = self.media_info();
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        if device.current_run.is_some() {
            device.finish_run();
            device.broadcast_state(&host_port, media.as_ref());
        }
    }

    pub(crate) fn start_foreign_run(
        &mut self,
        device_id: i64,
        creator_id: &str,
        creator_username: &str,
    ) {
        let (run_id, instance_uuid) = self.alloc_run_id();
        let host_port = self.host_port.clone();
        let media = self.media_info();
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        let snapshot = device
            .snapshots
            .iter()
            .find(|s| s.live)
            .or_else(|| device.snapshots.first())
            .expect("device has a snapshot");
        let run = RunRecord {
            instance_id: run_id,
            instance_uuid,
            creator_id: creator_id.to_owned(),
            creator_username: creator_username.to_owned(),
            created_at: DEFAULT_CREATED_AT.to_owned(),
            started_at: Some(DEFAULT_STARTED_AT.to_owned()),
            running_at: Some(DEFAULT_RUNNING_AT.to_owned()),
            ended_at: None,
            max_runtime: 3600,
            runtime: 0,
            snapshot_id: snapshot.id,
            snapshot_name: snapshot.name.clone(),
            firmware_version_id: device.firmware_version_id.clone(),
            firmware_version_display_name: Some(device.firmware_version_display_name.clone()),
            status: "running".to_owned(),
        };
        device.status = "running".to_owned();
        device.stop_in_progress = false;
        device.instance_ready = false;
        device.key_log.clear();
        device.active_app = None;
        device.ecp_launches.clear();
        device.port_txs.clear();
        device.current_run = Some(run);
        device.broadcast_state(&host_port, media.as_ref());
    }

    pub(crate) fn push_state(&self, device_id: i64, state_version: i64) {
        let device = self
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .expect("device exists");
        let media = self.media_info();
        let msg = device.state_message_json(&self.host_port, media.as_ref(), state_version);
        let _ = device.state_tx.send(StateEvent::Message(msg));
    }

    pub(crate) fn close_state_sockets(&self, device_id: i64) {
        let device = self
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .expect("device exists");
        let _ = device.state_tx.send(StateEvent::Close);
    }

    pub(crate) fn close_port_sockets(&mut self, device_id: i64) {
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        device.port_txs.clear();
    }

    pub(crate) fn push_firmware_log(&self, device_id: i64, line: &str) {
        let device = self
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .expect("device exists");
        let _ = device.firmware_log_tx.send(line.as_bytes().to_vec());
    }

    pub(crate) fn subscribe_port(
        &mut self,
        uuid: &str,
        port: u16,
    ) -> Option<broadcast::Receiver<Vec<u8>>> {
        let device = self.find_running_by_uuid_mut(uuid)?;
        let tx = device
            .port_txs
            .entry(port)
            .or_insert_with(|| broadcast::channel(64).0);
        Some(tx.subscribe())
    }

    pub(crate) fn push_port_data(&self, device_id: i64, port: u16, bytes: &[u8]) {
        let device = self
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .expect("device exists");
        if let Some(tx) = device.port_txs.get(&port) {
            let _ = tx.send(bytes.to_vec());
        }
    }

    pub(crate) fn set_instance_ready(&mut self, device_id: i64, ready: bool) {
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        device.instance_ready = ready;
    }

    pub(crate) fn set_ecp_refused(&mut self, device_id: i64, refused: bool) {
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        device.ecp_refused = refused;
    }

    pub(crate) fn set_ecp_limited(&mut self, device_id: i64, limited: bool) {
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        device.ecp_limited = limited;
    }

    pub(crate) fn set_media_fields_absent(&mut self, device_id: i64, absent: bool) {
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        device.media_fields_absent = absent;
    }

    pub(crate) fn set_janus_websocket_url(&mut self, device_id: i64, url: Option<String>) {
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        device.janus_websocket_url_override = url;
    }

    pub(crate) fn keys(&self, device_id: i64) -> Vec<(String, String)> {
        let device = self
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .expect("device exists");
        device.key_log.clone()
    }

    pub(crate) fn ecp_launches(&self, device_id: i64) -> Vec<String> {
        let device = self
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .expect("device exists");
        device.ecp_launches.clone()
    }

    pub(crate) fn instance_uuid(&self, device_id: i64) -> Option<String> {
        let device = self.devices.iter().find(|d| d.id == device_id)?;
        if device.status == "running" {
            device.current_run.as_ref().map(|r| r.instance_uuid.clone())
        } else {
            None
        }
    }

    pub(crate) fn set_dev_password(&mut self, device_id: i64, password: &str) {
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        device.dev_password = password.to_owned();
    }

    pub(crate) fn set_sideload_marker(&mut self, device_id: i64, port: u16, bytes: Option<&[u8]>) {
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        device.sideload_marker = bytes.map(|data| (port, data.to_vec()));
    }

    pub(crate) fn device_ids(&self) -> Vec<i64> {
        self.devices.iter().map(|d| d.id).collect()
    }

    pub(crate) fn device_in_transition(&self, device_id: i64) -> bool {
        self.devices
            .iter()
            .find(|d| d.id == device_id)
            .is_some_and(|d| d.status == "pending" || d.stop_in_progress)
    }

    pub(crate) fn set_start_run_hidden(&mut self, hidden: bool) {
        self.start_run_hidden = hidden;
        for device in &mut self.devices {
            device.start_run_hidden = hidden;
        }
    }

    pub(crate) fn fail_pending_start(&mut self, device_id: i64) {
        let host_port = self.host_port.clone();
        let media = self.media_info();
        let device = self
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("device exists");
        if device.status == "pending" {
            device.status = "shutdown".to_owned();
            device.instance_ready = false;
            device.active_app = None;
            device.current_run = None;
            device.port_txs.clear();
            device.broadcast_state(&host_port, media.as_ref());
        }
    }

    pub(crate) fn installed_app(&self, device_id: i64) -> Option<Vec<u8>> {
        let device = self
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .expect("device exists");
        device.installed_app.clone()
    }

    pub(crate) fn find_running_by_uuid(&self, uuid: &str) -> Option<&DeviceRecord> {
        self.devices.iter().find(|d| {
            d.status == "running"
                && d.current_run
                    .as_ref()
                    .is_some_and(|r| r.instance_uuid == uuid)
        })
    }

    pub(crate) fn find_running_by_uuid_mut(&mut self, uuid: &str) -> Option<&mut DeviceRecord> {
        self.devices.iter_mut().find(|d| {
            d.status == "running"
                && d.current_run
                    .as_ref()
                    .is_some_and(|r| r.instance_uuid == uuid)
        })
    }

    pub(crate) fn user_json(&self) -> Value {
        let stb_count = self
            .devices
            .iter()
            .filter(|d| d.device_type == "stb")
            .count();
        let tv_count = self
            .devices
            .iter()
            .filter(|d| d.device_type == "tv")
            .count();
        json!({
            "id": DEFAULT_USER_ID,
            "username": DEFAULT_USERNAME,
            "email": DEFAULT_USER_EMAIL,
            "full_name": "Test User",
            "organisation": {
                "id": 1,
                "idp_id": DEFAULT_IDP_ID,
                "name": "Example Org",
                "max_devices": 5,
                "max_snapshots": 20,
                "max_project_runtime": MAX_PROJECT_RUNTIME,
                "current_devices": {
                    "stb": stb_count,
                    "tv": tv_count,
                },
            },
        })
    }

    pub(crate) fn trial_status_json() -> Value {
        json!({
            "plan_status": "trial",
            "trial": {
                "mins_limit": 600,
                "mins_used": 42,
            },
        })
    }
}

/// Add `x_standin_extra` to every JSON object in `value` (risk R3).
///
/// Free-form map fields (`current_devices` and `properties`) stay unchanged so typed
/// map decoders succeed.
pub(crate) fn add_extra(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len() + 1);
            for (key, val) in map {
                if key == "current_devices" || key == "properties" {
                    out.insert(key, val);
                } else {
                    out.insert(key, add_extra(val));
                }
            }
            out.insert(
                "x_standin_extra".to_owned(),
                json!({ "note": "unknown field" }),
            );
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(add_extra).collect()),
        other => other,
    }
}
