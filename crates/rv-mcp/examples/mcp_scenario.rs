//! Scenario MCP client for `scripts/live-check-mcp.sh`.
#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation,
};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::{ClientHandler, ServiceExt};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::time::sleep;

const CHANNEL_MARKER: &str = "roku-vision live check: channel started";
const LOG_POLL_LIMIT: Duration = Duration::from_secs(20);
const LOG_POLL_INTERVAL: Duration = Duration::from_millis(500);
const VIDEO_LIVE_LIMIT: Duration = Duration::from_secs(60);
const VIDEO_POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug)]
struct Args {
    bin: PathBuf,
    device: String,
    snapshot: String,
    max_runtime_minutes: u32,
    archive: PathBuf,
    work: PathBuf,
    token_file: Option<PathBuf>,
    dev_password_file: Option<PathBuf>,
    stand_in: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut iter = env::args().skip(1);
    let mut bin = None;
    let mut device = None;
    let mut snapshot = None;
    let mut max_runtime_minutes = None;
    let mut archive = None;
    let mut work = None;
    let mut token_file = None;
    let mut dev_password_file = None;
    let mut stand_in = false;

    let next_val = |flag: &str, it: &mut std::iter::Skip<env::Args>| -> Result<String, String> {
        it.next().ok_or_else(|| format!("missing value for {flag}"))
    };

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                return Err(String::from(
                    "Usage: mcp_scenario --bin PATH --device ID --snapshot S --max-runtime-minutes N --archive ZIP --work DIR [--token-file PATH] [--dev-password-file PATH] [--stand-in]",
                ));
            }
            "--bin" => bin = Some(PathBuf::from(next_val("--bin", &mut iter)?)),
            "--device" => device = Some(next_val("--device", &mut iter)?),
            "--snapshot" => snapshot = Some(next_val("--snapshot", &mut iter)?),
            "--max-runtime-minutes" => {
                let raw = next_val("--max-runtime-minutes", &mut iter)?;
                let n: u32 = raw
                    .parse()
                    .map_err(|_| format!("invalid --max-runtime-minutes: {raw}"))?;
                max_runtime_minutes = Some(n);
            }
            "--archive" => archive = Some(PathBuf::from(next_val("--archive", &mut iter)?)),
            "--work" => work = Some(PathBuf::from(next_val("--work", &mut iter)?)),
            "--token-file" => {
                token_file = Some(PathBuf::from(next_val("--token-file", &mut iter)?));
            }
            "--dev-password-file" => {
                dev_password_file =
                    Some(PathBuf::from(next_val("--dev-password-file", &mut iter)?));
            }
            "--stand-in" => stand_in = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(Args {
        bin: bin.ok_or("missing --bin")?,
        device: device.ok_or("missing --device")?,
        snapshot: snapshot.ok_or("missing --snapshot")?,
        max_runtime_minutes: max_runtime_minutes.ok_or("missing --max-runtime-minutes")?,
        archive: archive.ok_or("missing --archive")?,
        work: work.ok_or("missing --work")?,
        token_file,
        dev_password_file,
        stand_in,
    })
}

#[derive(Clone, Default)]
struct ScenarioClient;

impl ClientHandler for ScenarioClient {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("rv-mcp-scenario", env!("CARGO_PKG_VERSION")),
        )
    }
}

#[derive(Serialize)]
struct StepRecord {
    step: String,
    name: String,
    result: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

#[derive(Serialize)]
struct Report {
    steps: Vec<StepRecord>,
    run_id: Option<i64>,
    host_pid: Option<u32>,
    device_id: String,
}

impl Report {
    fn new(device: &str) -> Self {
        Self {
            steps: Vec::new(),
            run_id: None,
            host_pid: None,
            device_id: device.to_owned(),
        }
    }

    fn record(
        &mut self,
        out_path: &Path,
        step: &str,
        name: &str,
        result: &str,
        detail: Option<String>,
    ) {
        println!("step {step} {name}: {result}");
        self.steps.push(StepRecord {
            step: step.to_owned(),
            name: name.to_owned(),
            result: result.to_owned(),
            detail,
        });
        self.write(out_path);
    }

    fn write(&self, out_path: &Path) {
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            let tmp = out_path.with_extension("json.tmp");
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(&tmp, out_path);
            }
        }
    }

    fn has_failure(&self) -> bool {
        self.steps.iter().any(|s| s.result == "FAIL")
    }
}

async fn call_tool(
    client: &RunningService<RoleClient, ScenarioClient>,
    name: &str,
    args: Value,
) -> Result<CallToolResult, String> {
    let params = match args {
        Value::Object(map) => CallToolRequestParams::new(name.to_owned()).with_arguments(map),
        _ => CallToolRequestParams::new(name.to_owned()),
    };
    client
        .call_tool(params)
        .await
        .map_err(|err| format!("protocol error: {err}"))
}

fn is_ok_result(res: &CallToolResult) -> bool {
    res.is_error != Some(true)
}

fn error_summary(res: &CallToolResult) -> (Option<String>, String) {
    if let Some(body) = &res.structured_content
        && let Some(err) = body.get("error")
    {
        let kind = err.get("kind").and_then(Value::as_str).map(str::to_owned);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("tool error")
            .to_owned();
        return (kind, msg);
    }
    let text = res
        .content
        .first()
        .and_then(|block| block.as_text())
        .map(|block| block.text.clone())
        .unwrap_or_else(|| String::from("tool error"));
    (None, text)
}

fn save_still(res: &CallToolResult, path: &Path) -> Result<usize, String> {
    let img = res
        .content
        .iter()
        .find_map(|block| block.as_image())
        .ok_or("no image block in result")?;
    let bytes = BASE64_STANDARD
        .decode(&img.data)
        .map_err(|err| format!("invalid base64 image: {err}"))?;
    fs::write(path, &bytes).map_err(|err| format!("cannot write {}: {err}", path.display()))?;
    Ok(bytes.len())
}

async fn wait_video_live(client: &RunningService<RoleClient, ScenarioClient>) {
    let deadline = Instant::now() + VIDEO_LIVE_LIMIT;
    while Instant::now() < deadline {
        if let Ok(res) = call_tool(client, "session_status", json!({})).await
            && is_ok_result(&res)
            && let Some(body) = &res.structured_content
            && body["session"]["video"]["state"] == "live"
        {
            return;
        }
        sleep(VIDEO_POLL_INTERVAL).await;
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(msg) => {
            eprintln!("mcp_scenario: {msg}");
            return ExitCode::from(2);
        }
    };

    if let Err(err) = fs::create_dir_all(&args.work) {
        eprintln!("mcp_scenario: cannot create work folder: {err}");
        return ExitCode::from(1);
    }

    let out_path = args.work.join("mcp-result.json");
    let log_path = args.work.join("mcp.log");
    let mut report = Report::new(&args.device);
    report.write(&out_path);

    let log_file = match File::create(&log_path) {
        Ok(file) => file,
        Err(err) => {
            eprintln!("mcp_scenario: cannot create mcp.log: {err}");
            return ExitCode::from(1);
        }
    };

    let mut cmd = Command::new(&args.bin);
    if let Some(token_file) = &args.token_file {
        cmd.arg("--token-file").arg(token_file);
    }
    cmd.arg("mcp");
    if let Some(pw_file) = &args.dev_password_file {
        cmd.arg("--dev-password-file").arg(pw_file);
    }

    let (transport, _) = match TokioChildProcess::builder(cmd)
        .stderr(Stdio::from(log_file))
        .spawn()
    {
        Ok(pair) => pair,
        Err(err) => {
            report.record(
                &out_path,
                "1",
                "initialize",
                "FAIL",
                Some(format!("spawn failed: {err}")),
            );
            return ExitCode::from(1);
        }
    };

    let client = match ScenarioClient.serve(transport).await {
        Ok(client) => client,
        Err(err) => {
            report.record(
                &out_path,
                "1",
                "initialize",
                "FAIL",
                Some(format!("handshake failed: {err}")),
            );
            return ExitCode::from(1);
        }
    };

    // Step 1: list tools (25).
    match client.list_all_tools().await {
        Ok(tools) if tools.len() == 25 => {
            report.record(&out_path, "1", "initialize", "PASS", None);
        }
        Ok(tools) => {
            report.record(
                &out_path,
                "1",
                "initialize",
                "FAIL",
                Some(format!("expected 25 tools, got {}", tools.len())),
            );
        }
        Err(err) => {
            report.record(
                &out_path,
                "1",
                "initialize",
                "FAIL",
                Some(format!("list_tools failed: {err}")),
            );
        }
    }

    // Step 2: account_info.
    match call_tool(&client, "account_info", json!({})).await {
        Ok(res) if is_ok_result(&res) => {
            report.record(&out_path, "2", "account_info", "PASS", None);
        }
        Ok(res) => {
            let (_, msg) = error_summary(&res);
            report.record(&out_path, "2", "account_info", "FAIL", Some(msg));
        }
        Err(err) => report.record(&out_path, "2", "account_info", "FAIL", Some(err)),
    }

    // Step 3: devices_list.
    match call_tool(&client, "devices_list", json!({})).await {
        Ok(res) if is_ok_result(&res) => {
            let found = res
                .structured_content
                .as_ref()
                .and_then(|v| v["devices"].as_array())
                .is_some_and(|list| {
                    list.iter().any(|dev| {
                        dev["name"].as_str() == Some(args.device.as_str())
                            || dev["id"].as_i64().map(|id| id.to_string()).as_deref()
                                == Some(args.device.as_str())
                    })
                });
            if found {
                report.record(&out_path, "3", "devices_list", "PASS", None);
            } else {
                report.record(
                    &out_path,
                    "3",
                    "devices_list",
                    "FAIL",
                    Some(String::from("target device not in list")),
                );
            }
        }
        Ok(res) => {
            let (_, msg) = error_summary(&res);
            report.record(&out_path, "3", "devices_list", "FAIL", Some(msg));
        }
        Err(err) => report.record(&out_path, "3", "devices_list", "FAIL", Some(err)),
    }

    // Step 4: session_open.
    let mut opened = false;
    match call_tool(
        &client,
        "session_open",
        json!({
            "device": args.device,
            "snapshot": args.snapshot,
            "max_runtime_minutes": args.max_runtime_minutes,
        }),
    )
    .await
    {
        Ok(res) if is_ok_result(&res) => {
            if let Some(body) = &res.structured_content {
                let run_id = body["session"]["run_id"]
                    .as_i64()
                    .or_else(|| body["host"]["run_id"].as_i64());
                let host_pid = body["host"]["pid"]
                    .as_u64()
                    .and_then(|p| u32::try_from(p).ok());
                if let Some(did) = body["host"]["device_id"].as_i64() {
                    report.device_id = did.to_string();
                }
                report.run_id = run_id;
                report.host_pid = host_pid;
                let ready = body["host"]["state"] == "ready";
                if ready && run_id.is_some() {
                    opened = true;
                    report.record(&out_path, "4", "session_open", "PASS", None);
                } else {
                    report.record(
                        &out_path,
                        "4",
                        "session_open",
                        "FAIL",
                        Some(format!("ready={ready}, run_id={run_id:?}")),
                    );
                }
            } else {
                report.record(
                    &out_path,
                    "4",
                    "session_open",
                    "FAIL",
                    Some(String::from("missing structured content")),
                );
            }
        }
        Ok(res) => {
            let (_, msg) = error_summary(&res);
            report.record(&out_path, "4", "session_open", "FAIL", Some(msg));
        }
        Err(err) => report.record(&out_path, "4", "session_open", "FAIL", Some(err)),
    }

    let mut closed = false;
    if opened {
        // Step 5: session_status.
        match call_tool(&client, "session_status", json!({})).await {
            Ok(res) if is_ok_result(&res) => {
                report.record(&out_path, "5", "session_status", "PASS", None);
            }
            Ok(res) => {
                let (_, msg) = error_summary(&res);
                report.record(&out_path, "5", "session_status", "FAIL", Some(msg));
            }
            Err(err) => report.record(&out_path, "5", "session_status", "FAIL", Some(err)),
        }

        // Wait for live video before taking stills.
        wait_video_live(&client).await;

        // Step 6: screenshot (960 px wide -> still-1.jpg).
        match call_tool(&client, "screenshot", json!({})).await {
            Ok(res) if is_ok_result(&res) => {
                let width = res
                    .structured_content
                    .as_ref()
                    .and_then(|v| v["still"]["image"]["width"].as_u64());
                match save_still(&res, &args.work.join("still-1.jpg")) {
                    Ok(_) if width == Some(960) => {
                        report.record(&out_path, "6", "screenshot", "PASS", None);
                    }
                    Ok(_) if args.stand_in && width.is_some_and(|w| w > 0) => {
                        report.record(
                            &out_path,
                            "6",
                            "screenshot",
                            "DATA",
                            Some(format!("stand-in width={width:?}")),
                        );
                    }
                    Ok(_) => {
                        report.record(
                            &out_path,
                            "6",
                            "screenshot",
                            "FAIL",
                            Some(format!("expected width 960, got {width:?}")),
                        );
                    }
                    Err(err) => report.record(&out_path, "6", "screenshot", "FAIL", Some(err)),
                }
            }
            Ok(res) => {
                let (_, msg) = error_summary(&res);
                report.record(&out_path, "6", "screenshot", "FAIL", Some(msg));
            }
            Err(err) => report.record(&out_path, "6", "screenshot", "FAIL", Some(err)),
        }

        // Step 7: press Down and Up with still: true.
        for (step_id, name, key, file) in [
            ("7a", "press-down", "Down", "still-2.jpg"),
            ("7b", "press-up", "Up", "still-3.jpg"),
        ] {
            match call_tool(&client, "press", json!({ "keys": [key], "still": true })).await {
                Ok(res) if is_ok_result(&res) => {
                    let stable = res
                        .structured_content
                        .as_ref()
                        .and_then(|v| v["stable"].as_bool());
                    match save_still(&res, &args.work.join(file)) {
                        Ok(_) if stable == Some(true) => {
                            report.record(&out_path, step_id, name, "PASS", None);
                        }
                        Ok(_) if stable == Some(false) => {
                            report.record(
                                &out_path,
                                step_id,
                                name,
                                "LIMIT",
                                Some(String::from("wait reached time limit")),
                            );
                        }
                        Ok(_) => {
                            report.record(
                                &out_path,
                                step_id,
                                name,
                                "FAIL",
                                Some(String::from("missing stable flag")),
                            );
                        }
                        Err(err) => report.record(&out_path, step_id, name, "FAIL", Some(err)),
                    }
                }
                Ok(res) => {
                    let (_, msg) = error_summary(&res);
                    report.record(&out_path, step_id, name, "FAIL", Some(msg));
                }
                Err(err) => report.record(&out_path, step_id, name, "FAIL", Some(err)),
            }
        }

        // Step 8: wait_stable.
        match call_tool(&client, "wait_stable", json!({ "timeout_ms": 10_000 })).await {
            Ok(res) if is_ok_result(&res) => {
                let stable = res
                    .structured_content
                    .as_ref()
                    .and_then(|v| v["stable"].as_bool());
                match stable {
                    Some(true) => report.record(&out_path, "8", "wait_stable", "PASS", None),
                    Some(false) => report.record(
                        &out_path,
                        "8",
                        "wait_stable",
                        "LIMIT",
                        Some(String::from("wait reached time limit")),
                    ),
                    None => report.record(
                        &out_path,
                        "8",
                        "wait_stable",
                        "FAIL",
                        Some(String::from("missing stable flag")),
                    ),
                }
            }
            Ok(res) => {
                let (_, msg) = error_summary(&res);
                report.record(&out_path, "8", "wait_stable", "FAIL", Some(msg));
            }
            Err(err) => report.record(&out_path, "8", "wait_stable", "FAIL", Some(err)),
        }

        // Step 9: apps_list, active_app, ecp_query.
        match call_tool(&client, "apps_list", json!({})).await {
            Ok(res) if is_ok_result(&res) => {
                report.record(&out_path, "9a", "apps_list", "PASS", None);
            }
            Ok(res) => {
                let (kind, msg) = error_summary(&res);
                if args.stand_in && kind.as_deref() == Some("device_refused") {
                    report.record(&out_path, "9a", "apps_list", "LIMIT", Some(msg));
                } else {
                    report.record(&out_path, "9a", "apps_list", "FAIL", Some(msg));
                }
            }
            Err(err) => report.record(&out_path, "9a", "apps_list", "FAIL", Some(err)),
        }

        match call_tool(&client, "active_app", json!({})).await {
            Ok(res) if is_ok_result(&res) => {
                report.record(&out_path, "9b", "active_app", "PASS", None);
            }
            Ok(res) => {
                let (_, msg) = error_summary(&res);
                report.record(&out_path, "9b", "active_app", "FAIL", Some(msg));
            }
            Err(err) => report.record(&out_path, "9b", "active_app", "FAIL", Some(err)),
        }

        match call_tool(&client, "ecp_query", json!({ "path": "query/device-info" })).await {
            Ok(res) if is_ok_result(&res) => {
                report.record(&out_path, "9c", "ecp_query", "PASS", None);
            }
            Ok(res) => {
                let (_, msg) = error_summary(&res);
                report.record(&out_path, "9c", "ecp_query", "FAIL", Some(msg));
            }
            Err(err) => report.record(&out_path, "9c", "ecp_query", "FAIL", Some(err)),
        }

        // Step 10: sideload install.
        match call_tool(
            &client,
            "sideload",
            json!({ "action": "install", "archive_path": args.archive }),
        )
        .await
        {
            Ok(res) if is_ok_result(&res) => {
                let outcome = res
                    .structured_content
                    .as_ref()
                    .and_then(|v| v["outcome"].as_str());
                if matches!(outcome, Some("installed" | "identical")) {
                    report.record(&out_path, "10", "sideload", "PASS", None);
                } else {
                    report.record(
                        &out_path,
                        "10",
                        "sideload",
                        "FAIL",
                        Some(format!("unexpected outcome={outcome:?}")),
                    );
                }
            }
            Ok(res) => {
                let (_, msg) = error_summary(&res);
                report.record(&out_path, "10", "sideload", "FAIL", Some(msg));
            }
            Err(err) => report.record(&out_path, "10", "sideload", "FAIL", Some(err)),
        }

        // Step 11: logs_read brightscript for marker (up to 20 s).
        let deadline = Instant::now() + LOG_POLL_LIMIT;
        let mut marker_found = false;
        let mut last_err = None;
        while Instant::now() < deadline {
            match call_tool(
                &client,
                "logs_read",
                json!({ "source": "brightscript", "after": 0, "limit": 1000 }),
            )
            .await
            {
                Ok(res) if is_ok_result(&res) => {
                    let hit = res
                        .structured_content
                        .as_ref()
                        .and_then(|v| v["lines"].as_array())
                        .is_some_and(|lines| {
                            lines.iter().any(|line| {
                                line["text"]
                                    .as_str()
                                    .is_some_and(|text| text.contains(CHANNEL_MARKER))
                            })
                        });
                    if hit {
                        marker_found = true;
                        break;
                    }
                }
                Ok(res) => {
                    last_err = Some(error_summary(&res).1);
                }
                Err(err) => {
                    last_err = Some(err);
                }
            }
            sleep(LOG_POLL_INTERVAL).await;
        }
        if marker_found {
            report.record(&out_path, "11", "logs_read", "PASS", None);
        } else {
            report.record(
                &out_path,
                "11",
                "logs_read",
                "FAIL",
                Some(last_err.unwrap_or_else(|| String::from("channel marker not found"))),
            );
        }

        // Step 12: type_text rv with still, then active_app (dev).
        match call_tool(&client, "type_text", json!({ "text": "rv", "still": true })).await {
            Ok(res) if is_ok_result(&res) => {
                let stable = res
                    .structured_content
                    .as_ref()
                    .and_then(|v| v["stable"].as_bool());
                match save_still(&res, &args.work.join("still-4.jpg")) {
                    Ok(_) if stable == Some(true) => {
                        report.record(&out_path, "12a", "type_text", "PASS", None);
                    }
                    Ok(_) if stable == Some(false) => {
                        report.record(
                            &out_path,
                            "12a",
                            "type_text",
                            "LIMIT",
                            Some(String::from("wait reached time limit")),
                        );
                    }
                    Ok(_) => report.record(
                        &out_path,
                        "12a",
                        "type_text",
                        "FAIL",
                        Some(String::from("missing stable flag")),
                    ),
                    Err(err) => report.record(&out_path, "12a", "type_text", "FAIL", Some(err)),
                }
            }
            Ok(res) => {
                let (_, msg) = error_summary(&res);
                report.record(&out_path, "12a", "type_text", "FAIL", Some(msg));
            }
            Err(err) => report.record(&out_path, "12a", "type_text", "FAIL", Some(err)),
        }

        match call_tool(&client, "active_app", json!({})).await {
            Ok(res) if is_ok_result(&res) => {
                let app_id = res
                    .structured_content
                    .as_ref()
                    .and_then(|v| v["app"]["id"].as_str());
                if app_id == Some("dev") {
                    report.record(&out_path, "12b", "active_app-dev", "PASS", None);
                } else {
                    report.record(
                        &out_path,
                        "12b",
                        "active_app-dev",
                        "FAIL",
                        Some(format!("expected app dev, got {app_id:?}")),
                    );
                }
            }
            Ok(res) => {
                let (_, msg) = error_summary(&res);
                report.record(&out_path, "12b", "active_app-dev", "FAIL", Some(msg));
            }
            Err(err) => report.record(&out_path, "12b", "active_app-dev", "FAIL", Some(err)),
        }

        // Step 13: press Home with still: true -> still-5.jpg.
        match call_tool(&client, "press", json!({ "keys": ["Home"], "still": true })).await {
            Ok(res) if is_ok_result(&res) => {
                let stable = res
                    .structured_content
                    .as_ref()
                    .and_then(|v| v["stable"].as_bool());
                match save_still(&res, &args.work.join("still-5.jpg")) {
                    Ok(_) if stable == Some(true) => {
                        report.record(&out_path, "13", "press-home", "PASS", None);
                    }
                    Ok(_) if stable == Some(false) => {
                        report.record(
                            &out_path,
                            "13",
                            "press-home",
                            "LIMIT",
                            Some(String::from("wait reached time limit")),
                        );
                    }
                    Ok(_) => report.record(
                        &out_path,
                        "13",
                        "press-home",
                        "FAIL",
                        Some(String::from("missing stable flag")),
                    ),
                    Err(err) => report.record(&out_path, "13", "press-home", "FAIL", Some(err)),
                }
            }
            Ok(res) => {
                let (_, msg) = error_summary(&res);
                report.record(&out_path, "13", "press-home", "FAIL", Some(msg));
            }
            Err(err) => report.record(&out_path, "13", "press-home", "FAIL", Some(err)),
        }

        // Step 14: session_close with stop: stop.
        match call_tool(&client, "session_close", json!({ "stop": "stop" })).await {
            Ok(res) if is_ok_result(&res) => {
                if let Some(body) = &res.structured_content {
                    let reason = body["outcome"]["reason"].as_str();
                    let ended = body["host_ended"].as_bool();
                    let ended_at = body["outcome"]["proof"]["ended_at"]
                        .as_str()
                        .filter(|s| !s.is_empty());
                    if reason == Some("explicit_stop") && ended == Some(true) && ended_at.is_some()
                    {
                        closed = true;
                        report.record(&out_path, "14", "session_close", "PASS", None);
                    } else {
                        report.record(
                            &out_path,
                            "14",
                            "session_close",
                            "FAIL",
                            Some(format!(
                                "reason={reason:?}, host_ended={ended:?}, ended_at={ended_at:?}"
                            )),
                        );
                    }
                } else {
                    report.record(
                        &out_path,
                        "14",
                        "session_close",
                        "FAIL",
                        Some(String::from("missing structured content")),
                    );
                }
            }
            Ok(res) => {
                let (_, msg) = error_summary(&res);
                report.record(&out_path, "14", "session_close", "FAIL", Some(msg));
            }
            Err(err) => report.record(&out_path, "14", "session_close", "FAIL", Some(err)),
        }

        // Step 15: runs_list shows ended_at for the run.
        if let Some(run_id) = report.run_id {
            match call_tool(
                &client,
                "runs_list",
                json!({ "device": args.device, "limit": 10 }),
            )
            .await
            {
                Ok(res) if is_ok_result(&res) => {
                    let has_end = res
                        .structured_content
                        .as_ref()
                        .and_then(|v| v["runs"].as_array())
                        .is_some_and(|runs| {
                            runs.iter().any(|run| {
                                run["run_id"].as_i64() == Some(run_id)
                                    && run["ended_at"].as_str().is_some_and(|s| !s.is_empty())
                            })
                        });
                    if has_end {
                        report.record(&out_path, "15", "runs_list", "PASS", None);
                    } else {
                        report.record(
                            &out_path,
                            "15",
                            "runs_list",
                            "FAIL",
                            Some(format!("run {run_id} missing ended_at")),
                        );
                    }
                }
                Ok(res) => {
                    let (_, msg) = error_summary(&res);
                    report.record(&out_path, "15", "runs_list", "FAIL", Some(msg));
                }
                Err(err) => report.record(&out_path, "15", "runs_list", "FAIL", Some(err)),
            }
        } else {
            report.record(
                &out_path,
                "15",
                "runs_list",
                "FAIL",
                Some(String::from("no run_id recorded")),
            );
        }
    }

    if opened && !closed {
        let _ = call_tool(&client, "session_close", json!({ "stop": "stop" })).await;
    }

    let _ = client.cancel().await;
    if report.has_failure() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
