//! Start the RCE stand-in for a manual check or for `--live-check`.
//!
//! The stand-in uses only made-up data. Run it with
//! `cargo run -p rv-testkit --example standin` or pass `--live-check`.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::future;
use std::io::{self, Write as _};
use std::sync::Arc;
use std::time::Duration;

use rv_testkit::media::{TurnStandInConfig, live_clip_packets};
use rv_testkit::rce::{MediaStandInConfig, RceStandIn};
use tempfile::TempDir;

const LIVE_CHECK_SNAPSHOT: &str = "made-up-snapshot";
const LIVE_CHECK_PASSWORD: &str = "made-up-dev-password";
const LIVE_CHECK_MARKER: &[u8] = b"roku-vision live check: channel started\r\n";

#[tokio::main]
async fn main() {
    let live_check = env::args().nth(1).as_deref() == Some("--live-check");
    if live_check {
        run_live_check().await;
    } else {
        run_default().await;
    }
}

async fn run_default() {
    let standin = RceStandIn::start().await;
    let device_id = standin.add_device("check-device", "stb");
    println!("url: {}", standin.base_url());
    println!("token: {}", standin.token());
    println!("device: {device_id} (check-device)");
    println!("Push Enter to stop the stand-in.");
    let _ = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        io::stdin().read_line(&mut line)
    })
    .await;
}

async fn run_live_check() {
    let standin = Arc::new(RceStandIn::start().await);
    standin.set_start_run_hidden(true);
    let device_id = standin.add_device("live-check-device", "stb");
    standin.add_snapshot(device_id, LIVE_CHECK_SNAPSHOT);
    standin.set_dev_password(device_id, LIVE_CHECK_PASSWORD);
    standin.set_ecp_limited(device_id, true);
    standin.set_sideload_marker(device_id, 8085, Some(LIVE_CHECK_MARKER));
    let media_clip = live_clip_packets();
    let media = standin
        .enable_media(MediaStandInConfig {
            clip: media_clip,
            speed: 1.0,
            repeat: true,
            rtx: true,
            turn: TurnStandInConfig::default(),
        })
        .await;

    let temp = TempDir::new().expect("create temp folder");
    let token_path = temp.path().join("token");
    let pass_path = temp.path().join("dev-password");
    fs::write(&token_path, format!("{}\n", standin.token())).expect("write token file");
    fs::write(&pass_path, format!("{LIVE_CHECK_PASSWORD}\n")).expect("write password file");

    standin.set_auto_advance(Some(Duration::from_secs(1)));

    let bg = Arc::clone(&standin);
    tokio::spawn(async move {
        let mut line_num: u64 = 1;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            for id in bg.device_ids() {
                if bg.device_status(id) == "running" {
                    bg.push_firmware_log(id, &format!("roku-vision stand-in log line {line_num}"));
                    line_num += 1;
                }
            }
        }
    });

    println!("url: {}", standin.base_url());
    println!("device_id: {device_id}");
    println!("token_file: {}", token_path.display());
    println!("dev_password_file: {}", pass_path.display());
    println!("snapshot: {LIVE_CHECK_SNAPSHOT}");
    println!("ready");
    let _ = io::stdout().flush();

    let _keep_temp = temp;
    let _keep_media = media;
    future::pending::<()>().await;
}
