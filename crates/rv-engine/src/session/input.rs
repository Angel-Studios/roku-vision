//! Serialized input queue and held-key list for a session.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rce_client::Secret;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::control::Control;
use crate::error::Result;
use crate::keys::RemoteKey;
use crate::views::{EcpView, KeysOutcome, LaunchOutcome, SideloadView, TextOutcome};

/// One queued control operation processed in arrival order by the input task.
pub(crate) enum InputJob {
    Press {
        keys: Vec<RemoteKey>,
        delay: Duration,
        reply: oneshot::Sender<Result<KeysOutcome>>,
    },
    Down {
        key: RemoteKey,
        reply: oneshot::Sender<Result<KeysOutcome>>,
    },
    Up {
        key: RemoteKey,
        reply: oneshot::Sender<Result<KeysOutcome>>,
    },
    Release {
        reply: oneshot::Sender<Result<Vec<KeysOutcome>>>,
    },
    Text {
        text: String,
        delay: Duration,
        reply: oneshot::Sender<Result<TextOutcome>>,
    },
    Launch {
        app: String,
        params: Vec<(String, String)>,
        reply: oneshot::Sender<Result<LaunchOutcome>>,
    },
    EcpPost {
        path: String,
        body: Option<Vec<u8>>,
        reply: oneshot::Sender<Result<EcpView>>,
    },
    SideloadInstall {
        archive: Vec<u8>,
        password: Secret,
        reply: oneshot::Sender<Result<SideloadView>>,
    },
    SideloadDelete {
        password: Secret,
        reply: oneshot::Sender<Result<SideloadView>>,
    },
}

/// Run queued input jobs one at a time until `cancel` fires or `rx` closes.
pub(crate) async fn run(
    mut rx: mpsc::Receiver<InputJob>,
    control: Control,
    held_keys: Arc<Mutex<Vec<RemoteKey>>>,
    cancel: CancellationToken,
) {
    loop {
        let job = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            maybe = rx.recv() => match maybe {
                Some(job) => job,
                None => break,
            },
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            () = run_job(job, &control, &held_keys) => {}
        }
    }
    rx.close();
    while rx.try_recv().is_ok() {}
}

/// Send `key_up` once for each held key in order (errors ignored) and clear the list.
pub(crate) async fn release_all(control: &Control, held_keys: &Mutex<Vec<RemoteKey>>) {
    let keys = take_held_keys(held_keys);
    for key in &keys {
        let _ = control.key_up(key).await;
    }
}

/// Clear the held-key list and send no `key_up` requests.
pub(crate) fn clear_held_keys(held_keys: &Mutex<Vec<RemoteKey>>) {
    let mut guard = held_keys.lock().unwrap_or_else(|err| err.into_inner());
    guard.clear();
}

/// Return the display names of held keys in press order.
pub(crate) fn held_key_names(held_keys: &Mutex<Vec<RemoteKey>>) -> Vec<String> {
    let guard = held_keys.lock().unwrap_or_else(|err| err.into_inner());
    guard.iter().map(ToString::to_string).collect()
}

fn take_held_keys(held_keys: &Mutex<Vec<RemoteKey>>) -> Vec<RemoteKey> {
    let mut guard = held_keys.lock().unwrap_or_else(|err| err.into_inner());
    std::mem::take(&mut *guard)
}

async fn run_job(job: InputJob, control: &Control, held_keys: &Mutex<Vec<RemoteKey>>) {
    match job {
        InputJob::Press { keys, delay, reply } => {
            let _ = reply.send(control.press(&keys, delay).await);
        }
        InputJob::Down { key, reply } => {
            let result = control.key_down(&key).await;
            if result.is_ok() {
                let mut guard = held_keys.lock().unwrap_or_else(|err| err.into_inner());
                if !guard.contains(&key) {
                    guard.push(key);
                }
            }
            let _ = reply.send(result);
        }
        InputJob::Up { key, reply } => {
            let result = control.key_up(&key).await;
            let mut guard = held_keys.lock().unwrap_or_else(|err| err.into_inner());
            guard.retain(|held| held != &key);
            let _ = reply.send(result);
        }
        InputJob::Release { reply } => {
            let keys = take_held_keys(held_keys);
            let mut outcomes = Vec::with_capacity(keys.len());
            let mut first_err = None;
            for key in &keys {
                match control.key_up(key).await {
                    Ok(outcome) => outcomes.push(outcome),
                    Err(err) => {
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                    }
                }
            }
            let result = match first_err {
                Some(err) => Err(err),
                None => Ok(outcomes),
            };
            let _ = reply.send(result);
        }
        InputJob::Text { text, delay, reply } => {
            let _ = reply.send(control.text(&text, delay).await);
        }
        InputJob::Launch { app, params, reply } => {
            let _ = reply.send(control.launch(&app, &params).await);
        }
        InputJob::EcpPost { path, body, reply } => {
            let _ = reply.send(control.ecp_post(&path, body).await);
        }
        InputJob::SideloadInstall {
            archive,
            password,
            reply,
        } => {
            let _ = reply.send(control.sideload_install(archive, &password).await);
        }
        InputJob::SideloadDelete { password, reply } => {
            let _ = reply.send(control.sideload_delete(&password).await);
        }
    }
}
