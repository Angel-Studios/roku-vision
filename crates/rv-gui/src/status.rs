//! Status line text, state labels, video area text, and close summaries.

use rv_engine::{
    CloseOutcome, CloseReason, DeviceView, NoticeCode, SessionState, SessionView, VideoState,
};

const SECONDS_PER_MINUTE: u64 = 60;
const SECONDS_PER_HOUR: u64 = 3_600;
const MILLIS_PER_SECOND: u64 = 1_000;

/// Short key and drop help text for the video area.
pub const HELP_TEXT: &str = "Keys: arrows, Enter (OK), Esc (Back), Home, Backspace. Type to send text. Drop a .zip file here to sideload.";

/// Public device facts shown on the status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceFacts {
    /// The device name.
    pub name: String,
    /// The device type text, for example `stb` or `tv`.
    pub device_type: String,
    /// The firmware display name, when known.
    pub firmware: Option<String>,
}

impl From<&DeviceView> for DeviceFacts {
    fn from(device: &DeviceView) -> Self {
        Self {
            name: device.name.clone(),
            device_type: device.device_type.clone(),
            firmware: device.firmware.clone(),
        }
    }
}

/// Return the display label for `state`.
pub fn state_label(state: &SessionState) -> &'static str {
    match state {
        SessionState::Starting => "Starting",
        SessionState::Booting => "Booting",
        SessionState::Ready => "Ready",
        SessionState::Stopping => "Stopping",
        SessionState::Stopped { .. } => "Stopped",
        SessionState::Closed => "Closed",
        SessionState::Failed { .. } => "Failed",
    }
}

/// Return the status label for `video`.
pub fn video_label(video: &VideoState) -> String {
    match video {
        VideoState::Off => String::from("video off"),
        VideoState::Connecting { attempt } => format!("video connecting (try {attempt})"),
        VideoState::Live { transport } => format!("video live ({transport})"),
        VideoState::Retry { delay_ms, .. } => {
            let secs = delay_ms.div_ceil(MILLIS_PER_SECOND);
            format!("video retry in {secs} s")
        }
        VideoState::Failed { .. } => String::from("video failed"),
    }
}

/// Format `secs` as `m:ss` below one hour, or `h:mm:ss` from one hour.
pub fn format_clock(secs: u64) -> String {
    if secs < SECONDS_PER_HOUR {
        let mins = secs / SECONDS_PER_MINUTE;
        let rem = secs % SECONDS_PER_MINUTE;
        format!("{mins}:{rem:02}")
    } else {
        let hours = secs / SECONDS_PER_HOUR;
        let mins = (secs % SECONDS_PER_HOUR) / SECONDS_PER_MINUTE;
        let rem = secs % SECONDS_PER_MINUTE;
        format!("{hours}:{mins:02}:{rem:02}")
    }
}

/// Format `usd` as `USD` with two decimals.
pub fn format_cost(usd: f64) -> String {
    let amount = if usd == 0.0 { 0.0 } else { usd };
    format!("USD {amount:.2}")
}

/// Format the bottom status line for `view` and optional `facts`.
///
/// Example: `my-player | stb | 16.1.4 | Ready | video live (udp) | 12:34 of 1:00:00 | USD 0.04`.
pub fn status_line(view: &SessionView, facts: Option<&DeviceFacts>) -> String {
    let mut parts = Vec::with_capacity(7);

    let name = facts
        .map(|item| item.name.as_str())
        .filter(|text| !text.is_empty())
        .unwrap_or(view.device_name.as_str());
    if !name.is_empty() {
        parts.push(name.to_owned());
    }

    if let Some(item) = facts {
        if !item.device_type.is_empty() {
            parts.push(item.device_type.clone());
        }
        if let Some(firmware) = item.firmware.as_deref().filter(|text| !text.is_empty()) {
            parts.push(firmware.to_owned());
        }
    }

    parts.push(state_label(&view.state).to_owned());
    parts.push(video_label(&view.video));

    if let (Some(runtime), Some(max_runtime)) = (
        view.runtime_secs,
        view.max_runtime_secs
            .and_then(|secs| u64::try_from(secs).ok()),
    ) {
        parts.push(format!(
            "{} of {}",
            format_clock(runtime),
            format_clock(max_runtime)
        ));
    }

    if let Some(cost) = view.cost_usd {
        parts.push(format_cost(cost));
    }

    parts.join(" | ")
}

/// Title and detail text for the video area when no frame shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AreaText {
    /// The short title text.
    pub title: String,
    /// The detail text below the title.
    pub detail: String,
}

/// Return the text for the video area, or `None` when the video shows a frame.
pub fn video_area_text(view: &SessionView, has_frame: bool) -> Option<AreaText> {
    match &view.state {
        SessionState::Starting => Some(AreaText {
            title: String::from("Starting the device"),
            detail: String::from("RCE starts the device. This takes 20 s to 45 s."),
        }),
        SessionState::Booting => Some(AreaText {
            title: String::from("The device boots"),
            detail: String::from("Keys work when the device is ready."),
        }),
        SessionState::Ready => match &view.video {
            VideoState::Live { .. } if has_frame => None,
            VideoState::Off => Some(AreaText {
                title: String::from("Ready, with no video"),
                detail: String::from("This session has no video. Keys work."),
            }),
            VideoState::Failed { message } => Some(AreaText {
                title: String::from("Ready, with no video"),
                detail: format!("The video failed: {message}. Keys still work."),
            }),
            VideoState::Connecting { .. } | VideoState::Retry { .. } | VideoState::Live { .. } => {
                Some(AreaText {
                    title: String::from("Ready"),
                    detail: String::from(
                        "The video connects. The first 20 s of video can be black.",
                    ),
                })
            }
        },
        SessionState::Stopping => Some(AreaText {
            title: String::from("Stopping the device"),
            detail: String::from("The window waits for the proof of the stop."),
        }),
        SessionState::Stopped { proof } => {
            let detail = match proof {
                Some(record) => {
                    let runtime = u64::try_from(record.runtime_secs).unwrap_or(0);
                    format!(
                        "Run {}: {}, {}.",
                        record.run_id,
                        format_clock(runtime),
                        format_cost(record.cost_usd)
                    )
                }
                None => String::from("No run record."),
            };
            Some(AreaText {
                title: String::from("The device stopped"),
                detail,
            })
        }
        SessionState::Closed => Some(AreaText {
            title: String::from("The session ended"),
            detail: String::from("The device still runs."),
        }),
        SessionState::Failed { kind, message } => Some(AreaText {
            title: String::from("The session failed"),
            detail: format!("{kind}: {message}"),
        }),
    }
}

/// Return `true` when the video area shows a spinner for active work.
pub fn video_shows_spinner(view: &SessionView, has_frame: bool) -> bool {
    match &view.state {
        SessionState::Starting | SessionState::Booting | SessionState::Stopping => true,
        SessionState::Ready => {
            !has_frame
                && matches!(
                    view.video,
                    VideoState::Connecting { .. }
                        | VideoState::Retry { .. }
                        | VideoState::Live { .. }
                )
        }
        SessionState::Stopped { .. } | SessionState::Closed | SessionState::Failed { .. } => false,
    }
}

/// Return the message of the newest `RuntimeWarning` notice of `view`.
pub fn runtime_warning(view: &SessionView) -> Option<String> {
    view.notices
        .iter()
        .rev()
        .find(|notice| notice.code == NoticeCode::RuntimeWarning)
        .map(|notice| notice.message.clone())
}

/// Format the result of a close for the video area and for text output.
pub fn close_text(outcome: &CloseOutcome) -> String {
    let reason = close_reason_name(outcome.reason);
    if outcome.shutdown {
        if let Some(proof) = &outcome.proof {
            let run_id = outcome.run_id.unwrap_or(proof.run_id);
            let runtime = u64::try_from(proof.runtime_secs).unwrap_or(0);
            return format!(
                "Run {run_id} stopped ({reason}). Run time {}, {}.",
                format_clock(runtime),
                format_cost(proof.cost_usd)
            );
        }
        return match outcome.run_id {
            Some(run_id) => format!("Run {run_id} stopped ({reason}). No run record."),
            None if outcome.reason == CloseReason::NotRunning => {
                String::from("The device does not run.")
            }
            None => format!("The device stopped ({reason}). No run record."),
        };
    }

    if outcome.stop_sent {
        return match outcome.run_id {
            Some(run_id) => {
                format!("Run {run_id}: the stop was sent, but the device did not stop in time.")
            }
            None => String::from("The stop was sent, but the device did not stop in time."),
        };
    }

    if outcome.reason == CloseReason::NotRunning {
        return String::from("The device does not run.");
    }

    match outcome.run_id {
        Some(run_id) => format!("Run {run_id} still runs ({reason})."),
        None => String::from("The device does not run."),
    }
}

fn close_reason_name(reason: CloseReason) -> &'static str {
    match reason {
        CloseReason::StopAtExit => "stop_at_exit",
        CloseReason::ExplicitStop => "explicit_stop",
        CloseReason::KeepRunning => "keep_running",
        CloseReason::Attached => "attached",
        CloseReason::NotRunning => "not_running",
        CloseReason::IdleStop => "idle_stop",
        CloseReason::Failed => "failed",
    }
}

/// Return the run that a close with the default stop rules stops, or `None`.
///
/// The close stops a run that the session started, unless `--keep-running` is on or the
/// session ended.
pub fn close_may_stop_run(view: &SessionView) -> Option<i64> {
    if !view.attached && !view.keep_running && !view.state.is_end() {
        view.run_id
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use rv_engine::{DeviceState, Notice, RunClassView, RunProof};

    use super::*;

    fn sample_view(state: SessionState, video: VideoState) -> SessionView {
        SessionView {
            device_id: 101,
            device_name: String::from("my-player"),
            run_id: Some(42),
            class: Some(RunClassView::Owned),
            attached: false,
            keep_running: false,
            state,
            video,
            max_runtime_secs: Some(3_600),
            runtime_secs: Some(754),
            remaining_secs: Some(2_846),
            cost_usd: Some(0.04),
            idle_stop_secs: None,
            idle_secs: 0,
            held_keys: Vec::new(),
            first_actions: Vec::new(),
            notices: Vec::new(),
        }
    }

    fn sample_proof() -> RunProof {
        RunProof {
            run_id: 42,
            status: String::from("completed"),
            ended_at: Some(String::from("2026-12-17T00:12:34Z")),
            runtime_secs: 754,
            cost_usd: 0.04,
        }
    }

    #[test]
    fn state_labels() {
        assert_eq!(state_label(&SessionState::Starting), "Starting");
        assert_eq!(state_label(&SessionState::Booting), "Booting");
        assert_eq!(state_label(&SessionState::Ready), "Ready");
        assert_eq!(state_label(&SessionState::Stopping), "Stopping");
        assert_eq!(
            state_label(&SessionState::Stopped { proof: None }),
            "Stopped"
        );
        assert_eq!(
            state_label(&SessionState::Stopped {
                proof: Some(sample_proof()),
            }),
            "Stopped"
        );
        assert_eq!(state_label(&SessionState::Closed), "Closed");
        assert_eq!(
            state_label(&SessionState::Failed {
                kind: String::from("time_limit"),
                message: String::from("too slow"),
            }),
            "Failed"
        );
    }

    #[test]
    fn video_labels() {
        assert_eq!(video_label(&VideoState::Off), "video off");
        assert_eq!(
            video_label(&VideoState::Connecting { attempt: 2 }),
            "video connecting (try 2)"
        );
        assert_eq!(
            video_label(&VideoState::Live {
                transport: String::from("udp"),
            }),
            "video live (udp)"
        );
        assert_eq!(
            video_label(&VideoState::Retry {
                attempt: 3,
                delay_ms: 4_000,
                message: String::from("lost"),
            }),
            "video retry in 4 s"
        );
        assert_eq!(
            video_label(&VideoState::Retry {
                attempt: 1,
                delay_ms: 3_001,
                message: String::from("lost"),
            }),
            "video retry in 4 s"
        );
        assert_eq!(
            video_label(&VideoState::Retry {
                attempt: 1,
                delay_ms: 1,
                message: String::from("lost"),
            }),
            "video retry in 1 s"
        );
        assert_eq!(
            video_label(&VideoState::Failed {
                message: String::from("no decoder"),
            }),
            "video failed"
        );
    }

    #[test]
    fn format_clock_values() {
        assert_eq!(format_clock(0), "0:00");
        assert_eq!(format_clock(59), "0:59");
        assert_eq!(format_clock(60), "1:00");
        assert_eq!(format_clock(754), "12:34");
        assert_eq!(format_clock(3_600), "1:00:00");
        assert_eq!(format_clock(3_723), "1:02:03");
    }

    #[test]
    fn format_cost_values() {
        assert_eq!(format_cost(0.0), "USD 0.00");
        assert_eq!(format_cost(0.004), "USD 0.00");
        assert_eq!(format_cost(0.04), "USD 0.04");
        assert_eq!(format_cost(1.235), "USD 1.24");
    }

    #[test]
    fn status_line_full() {
        let device = DeviceView {
            id: 101,
            name: String::from("my-player"),
            device_type: String::from("stb"),
            status: DeviceState::Running,
            firmware: Some(String::from("16.1.4")),
            firmware_id: Some(String::from("fw-1")),
            last_snapshot_id: None,
            last_snapshot_name: None,
            note: None,
            serial_number: None,
            run: None,
        };
        let facts = DeviceFacts::from(&device);
        let view = sample_view(
            SessionState::Ready,
            VideoState::Live {
                transport: String::from("udp"),
            },
        );
        assert_eq!(
            status_line(&view, Some(&facts)),
            "my-player | stb | 16.1.4 | Ready | video live (udp) | 12:34 of 1:00:00 | USD 0.04"
        );
    }

    #[test]
    fn status_line_without_facts_and_times() {
        let mut view = sample_view(SessionState::Starting, VideoState::Off);
        view.runtime_secs = None;
        view.remaining_secs = None;
        view.cost_usd = None;
        let line = status_line(&view, None);
        assert_eq!(line, "my-player | Starting | video off");
        assert!(!line.contains("|  |"));

        let facts_no_fw = DeviceFacts {
            name: String::from("my-player"),
            device_type: String::from("tv"),
            firmware: None,
        };
        assert_eq!(
            status_line(&view, Some(&facts_no_fw)),
            "my-player | tv | Starting | video off"
        );
    }

    #[test]
    fn area_text_each_row() {
        assert_eq!(
            video_area_text(&sample_view(SessionState::Starting, VideoState::Off), false),
            Some(AreaText {
                title: String::from("Starting the device"),
                detail: String::from("RCE starts the device. This takes 20 s to 45 s."),
            })
        );
        assert_eq!(
            video_area_text(&sample_view(SessionState::Booting, VideoState::Off), false),
            Some(AreaText {
                title: String::from("The device boots"),
                detail: String::from("Keys work when the device is ready."),
            })
        );
        assert_eq!(
            video_area_text(
                &sample_view(
                    SessionState::Ready,
                    VideoState::Live {
                        transport: String::from("udp"),
                    },
                ),
                true
            ),
            None
        );
        assert_eq!(
            video_area_text(&sample_view(SessionState::Ready, VideoState::Off), false),
            Some(AreaText {
                title: String::from("Ready, with no video"),
                detail: String::from("This session has no video. Keys work."),
            })
        );
        assert_eq!(
            video_area_text(
                &sample_view(
                    SessionState::Ready,
                    VideoState::Failed {
                        message: String::from("no decoder"),
                    },
                ),
                false
            ),
            Some(AreaText {
                title: String::from("Ready, with no video"),
                detail: String::from("The video failed: no decoder. Keys still work."),
            })
        );
        let ready_connecting = Some(AreaText {
            title: String::from("Ready"),
            detail: String::from("The video connects. The first 20 s of video can be black."),
        });
        assert_eq!(
            video_area_text(
                &sample_view(SessionState::Ready, VideoState::Connecting { attempt: 1 }),
                false
            ),
            ready_connecting
        );
        assert_eq!(
            video_area_text(
                &sample_view(
                    SessionState::Ready,
                    VideoState::Retry {
                        attempt: 2,
                        delay_ms: 2_000,
                        message: String::from("timeout"),
                    },
                ),
                false
            ),
            ready_connecting
        );
        assert_eq!(
            video_area_text(
                &sample_view(
                    SessionState::Ready,
                    VideoState::Live {
                        transport: String::from("tls"),
                    },
                ),
                false
            ),
            ready_connecting
        );
        assert_eq!(
            video_area_text(&sample_view(SessionState::Stopping, VideoState::Off), false),
            Some(AreaText {
                title: String::from("Stopping the device"),
                detail: String::from("The window waits for the proof of the stop."),
            })
        );
        assert_eq!(
            video_area_text(
                &sample_view(
                    SessionState::Stopped {
                        proof: Some(sample_proof()),
                    },
                    VideoState::Off,
                ),
                false
            ),
            Some(AreaText {
                title: String::from("The device stopped"),
                detail: String::from("Run 42: 12:34, USD 0.04."),
            })
        );
        assert_eq!(
            video_area_text(
                &sample_view(SessionState::Stopped { proof: None }, VideoState::Off),
                false
            ),
            Some(AreaText {
                title: String::from("The device stopped"),
                detail: String::from("No run record."),
            })
        );
        assert_eq!(
            video_area_text(&sample_view(SessionState::Closed, VideoState::Off), false),
            Some(AreaText {
                title: String::from("The session ended"),
                detail: String::from("The device still runs."),
            })
        );
        assert_eq!(
            video_area_text(
                &sample_view(
                    SessionState::Failed {
                        kind: String::from("time_limit"),
                        message: String::from("ready wait ended"),
                    },
                    VideoState::Off,
                ),
                false
            ),
            Some(AreaText {
                title: String::from("The session failed"),
                detail: String::from("time_limit: ready wait ended"),
            })
        );
        assert_eq!(
            HELP_TEXT,
            "Keys: arrows, Enter (OK), Esc (Back), Home, Backspace. Type to send text. Drop a .zip file here to sideload."
        );
    }

    #[test]
    fn video_spinner_matches_active_transitions() {
        assert!(video_shows_spinner(
            &sample_view(SessionState::Starting, VideoState::Off),
            false
        ));
        assert!(video_shows_spinner(
            &sample_view(SessionState::Booting, VideoState::Off),
            false
        ));
        assert!(video_shows_spinner(
            &sample_view(SessionState::Stopping, VideoState::Off),
            false
        ));
        assert!(video_shows_spinner(
            &sample_view(SessionState::Ready, VideoState::Connecting { attempt: 1 }),
            false
        ));
        assert!(video_shows_spinner(
            &sample_view(
                SessionState::Ready,
                VideoState::Retry {
                    attempt: 1,
                    delay_ms: 1_000,
                    message: String::from("retry"),
                },
            ),
            false
        ));
        assert!(video_shows_spinner(
            &sample_view(
                SessionState::Ready,
                VideoState::Live {
                    transport: String::from("udp"),
                },
            ),
            false
        ));
        assert!(!video_shows_spinner(
            &sample_view(
                SessionState::Ready,
                VideoState::Live {
                    transport: String::from("udp"),
                },
            ),
            true
        ));
        assert!(!video_shows_spinner(
            &sample_view(SessionState::Ready, VideoState::Off),
            false
        ));
        assert!(!video_shows_spinner(
            &sample_view(
                SessionState::Ready,
                VideoState::Failed {
                    message: String::from("no decoder"),
                },
            ),
            false
        ));
        assert!(!video_shows_spinner(
            &sample_view(SessionState::Stopped { proof: None }, VideoState::Off),
            false
        ));
        assert!(!video_shows_spinner(
            &sample_view(SessionState::Closed, VideoState::Off),
            false
        ));
        assert!(!video_shows_spinner(
            &sample_view(
                SessionState::Failed {
                    kind: String::from("failed"),
                    message: String::from("error"),
                },
                VideoState::Off,
            ),
            false
        ));
    }

    #[test]
    fn runtime_warning_newest_notice() {
        let mut view = sample_view(SessionState::Ready, VideoState::Off);
        assert_eq!(runtime_warning(&view), None);

        view.notices.push(Notice {
            code: NoticeCode::OpenOwnedRun,
            message: String::from("other notice"),
        });
        assert_eq!(runtime_warning(&view), None);

        view.notices.push(Notice {
            code: NoticeCode::RuntimeWarning,
            message: String::from("first warning"),
        });
        view.notices.push(Notice {
            code: NoticeCode::RuntimeWarning,
            message: String::from("second warning"),
        });
        view.notices.push(Notice {
            code: NoticeCode::IdleStop,
            message: String::from("idle stop"),
        });
        assert_eq!(runtime_warning(&view).as_deref(), Some("second warning"));
    }

    #[test]
    fn close_text_each_row() {
        let with_proof = CloseOutcome {
            device_id: 101,
            run_id: Some(42),
            class: Some(RunClassView::Owned),
            reason: CloseReason::StopAtExit,
            stop_sent: true,
            shutdown: true,
            proof: Some(sample_proof()),
            notices: Vec::new(),
        };
        assert_eq!(
            close_text(&with_proof),
            "Run 42 stopped (stop_at_exit). Run time 12:34, USD 0.04."
        );

        let without_proof = CloseOutcome {
            reason: CloseReason::ExplicitStop,
            proof: None,
            ..with_proof.clone()
        };
        assert_eq!(
            close_text(&without_proof),
            "Run 42 stopped (explicit_stop). No run record."
        );

        let stop_timed_out = CloseOutcome {
            reason: CloseReason::IdleStop,
            stop_sent: true,
            shutdown: false,
            proof: None,
            ..with_proof.clone()
        };
        assert_eq!(
            close_text(&stop_timed_out),
            "Run 42: the stop was sent, but the device did not stop in time."
        );

        let attached = CloseOutcome {
            reason: CloseReason::Attached,
            stop_sent: false,
            shutdown: false,
            proof: None,
            ..with_proof.clone()
        };
        assert_eq!(close_text(&attached), "Run 42 still runs (attached).");

        let keep_running = CloseOutcome {
            reason: CloseReason::KeepRunning,
            stop_sent: false,
            shutdown: false,
            proof: None,
            ..with_proof.clone()
        };
        assert_eq!(
            close_text(&keep_running),
            "Run 42 still runs (keep_running)."
        );

        let not_running = CloseOutcome {
            run_id: None,
            class: None,
            reason: CloseReason::NotRunning,
            stop_sent: false,
            shutdown: false,
            proof: None,
            ..with_proof
        };
        assert_eq!(close_text(&not_running), "The device does not run.");
    }

    #[test]
    fn close_may_stop_run_matches_default_stop_rules() {
        let mut view = SessionView {
            device_id: 1,
            device_name: String::from("player"),
            run_id: Some(42),
            class: Some(RunClassView::Owned),
            attached: false,
            keep_running: false,
            state: SessionState::Ready,
            video: VideoState::Off,
            max_runtime_secs: Some(600),
            runtime_secs: Some(10),
            remaining_secs: Some(590),
            cost_usd: Some(0.01),
            idle_stop_secs: None,
            idle_secs: 0,
            held_keys: Vec::new(),
            first_actions: Vec::new(),
            notices: Vec::new(),
        };
        assert_eq!(close_may_stop_run(&view), Some(42));

        view.attached = true;
        assert_eq!(close_may_stop_run(&view), None);

        view.attached = false;
        view.keep_running = true;
        assert_eq!(close_may_stop_run(&view), None);

        view.keep_running = false;
        view.state = SessionState::Stopped { proof: None };
        assert_eq!(close_may_stop_run(&view), None);

        view.state = SessionState::Ready;
        view.run_id = None;
        assert_eq!(close_may_stop_run(&view), None);
    }
}
