//! Integration tests for the console port bridge and firmware log WebSockets.
#![forbid(unsafe_code)]

use std::time::Duration;

use rce_client::{
    ClientOptions, ConsolePort, DeviceId, Endpoints, ErrorKind, FirmwareId, InstanceClient,
    RceClient, Secret, StartRequest, select_snapshot,
};
use rv_testkit::rce::RceStandIn;

async fn setup_running() -> (RceStandIn, RceClient, DeviceId, InstanceClient) {
    let standin = RceStandIn::start().await;
    let options = ClientOptions {
        endpoints: Endpoints::test_server(standin.base_url().parse().expect("valid URL")),
        timeout: Duration::from_secs(2),
        retry_delay: Duration::from_millis(10),
        ..ClientOptions::default()
    };
    let client = RceClient::new(Secret::new(standin.token()), options).unwrap();
    let id = DeviceId(standin.add_device("dev-1", "stb"));
    let snaps = client.list_snapshots(id).await.unwrap();
    let live = select_snapshot(&snaps, "live").unwrap().id;
    client
        .start_device(
            id,
            &StartRequest {
                snapshot_id: live,
                firmware_version_id: FirmwareId("fw-3".to_owned()),
                max_runtime: 600,
            },
        )
        .await
        .unwrap();
    standin.advance(id.0);
    let dev = client.device(id).await.unwrap();
    let instance = client
        .instance(dev.running_device.as_ref().unwrap())
        .unwrap();
    (standin, client, id, instance)
}

#[test]
fn console_port_validation() {
    for ok in [8080, 8081, 8082, 8085, 8087, 9999, 49152, 65535] {
        assert_eq!(ConsolePort::new(ok).unwrap().get(), ok);
    }
    assert_eq!(ConsolePort::SCENEGRAPH.get(), 8080);
    assert_eq!(ConsolePort::DEBUGGER_CONTROL.get(), 8081);
    assert_eq!(ConsolePort::DEBUGGER_IO.get(), 8082);
    assert_eq!(ConsolePort::BRIGHTSCRIPT.get(), 8085);
    assert_eq!(ConsolePort::SCREENSAVER.get(), 8087);
    assert_eq!(ConsolePort::TYPESCRIPT_DEBUGGER.get(), 9999);

    for bad in [80, 8060, 8090, 49151, 0] {
        assert_eq!(
            ConsolePort::new(bad).unwrap_err().kind(),
            ErrorKind::Invalid
        );
    }
}

#[tokio::test]
async fn console_banner_echo_and_closed_port() {
    let (standin, _client, id, instance) = setup_running().await;
    let uuid = standin.instance_uuid(id.0).unwrap();

    let mut stream = instance.console(ConsolePort::BRIGHTSCRIPT).await.unwrap();
    let banner = stream.recv().await.unwrap().unwrap();
    assert_eq!(banner.as_ref(), b"made-up console banner\r\n");

    stream.send(b"help\n").await.unwrap();
    let reply = stream.recv().await.unwrap().unwrap();
    assert_eq!(reply.as_ref(), b"echo:help\n");
    stream.close().await.unwrap();

    // Handshake sent Authorization: Bearer <token>.
    let req = standin
        .requests()
        .into_iter()
        .find(|r| r.path == format!("/instance/{uuid}/api/v0/ports/8085"))
        .expect("console handshake recorded");
    assert_eq!(
        req.authorization.as_deref(),
        Some(format!("Bearer {}", standin.token()).as_str())
    );

    // Port 8081 returns 502 -> Unavailable.
    let err = instance
        .console(ConsolePort::DEBUGGER_CONTROL)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unavailable);
}

#[tokio::test]
async fn firmware_log_and_push() {
    let (standin, _client, id, instance) = setup_running().await;

    let mut full = instance.firmware_log(true).await.unwrap();
    assert_eq!(
        full.recv().await.unwrap().unwrap().as_ref(),
        b"made-up log line 1\n"
    );
    assert_eq!(
        full.recv().await.unwrap().unwrap().as_ref(),
        b"made-up log line 2\n"
    );
    full.close().await.unwrap();

    let mut tail = instance.firmware_log(false).await.unwrap();
    assert_eq!(
        tail.recv().await.unwrap().unwrap().as_ref(),
        b"made-up log line 2\n"
    );
    standin.push_firmware_log(id.0, "made-up log line 3\n");
    assert_eq!(
        tail.recv().await.unwrap().unwrap().as_ref(),
        b"made-up log line 3\n"
    );
    tail.close().await.unwrap();
}

#[tokio::test]
async fn auth_and_gone_instance() {
    let (standin, client, id, instance) = setup_running().await;
    let dev = client.device(id).await.unwrap();

    let bad_client = RceClient::new(
        Secret::new("wrong-token"),
        ClientOptions {
            endpoints: Endpoints::test_server(standin.base_url().parse().unwrap()),
            ..ClientOptions::default()
        },
    )
    .unwrap();
    let bad_inst = bad_client
        .instance(dev.running_device.as_ref().unwrap())
        .unwrap();
    assert_eq!(
        bad_inst
            .console(ConsolePort::BRIGHTSCRIPT)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Auth
    );

    client.stop_device(id).await.unwrap();
    standin.advance(id.0);
    assert_eq!(
        instance
            .console(ConsolePort::BRIGHTSCRIPT)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Unavailable
    );
}
