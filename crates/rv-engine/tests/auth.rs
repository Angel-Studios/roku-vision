//! Integration tests for `rv_engine::auth` against [`rv_testkit::rce::RceStandIn`].
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rce_client::Endpoints;
use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::auth::{self, ResolvedToken, TokenSource};
use rv_engine::{
    AccountOptions, ErrorKind, ExpiryState, MemoryStore, ProtectList, Secret, TokenStore as _,
};
use rv_testkit::rce::RceStandIn;
use url::Url;

const NOW_SECS: u64 = 1_767_225_600;
const DAY_SECS: u64 = 24 * 60 * 60;

fn options_for(standin: &RceStandIn) -> AccountOptions {
    let url = Url::parse(&standin.base_url()).expect("stand-in URL");
    AccountOptions {
        endpoints: Endpoints::test_server(url),
        profile: String::from("default"),
        protect: ProtectList::default(),
        default_max_runtime: DEFAULT_MAX_RUNTIME,
        journal_path: PathBuf::from("journal.json"),
        request_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(50),
        start_run_wait: START_RUN_WAIT,
        record_dir: None,
    }
}

fn make_jwt(exp_secs: u64) -> String {
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{exp_secs}}}"#));
    format!("{header}.{payload}.sig")
}

#[tokio::test]
async fn login_saves_valid_token_and_hides_it_in_output() {
    let standin = RceStandIn::start().await;
    let store = MemoryStore::default();
    let options = options_for(&standin);
    let now = UNIX_EPOCH + Duration::from_secs(NOW_SECS);
    let token_text = standin.token().to_owned();

    let status = auth::login(Secret::new(token_text.clone()), &store, &options, now)
        .await
        .expect("login succeeds");

    assert_eq!(status.profile, "default");
    assert_eq!(status.source, TokenSource::KeyStore);
    assert_eq!(status.user.id, standin.user_id());
    assert_eq!(status.organisation.name, "Example Org");

    let saved = store
        .load("default")
        .expect("load saved")
        .expect("token saved");
    assert_eq!(saved.expose(), token_text);

    let debug_text = format!("{status:?}");
    let json_text = serde_json::to_string(&status).expect("serialize status");
    assert!(!debug_text.contains(&token_text));
    assert!(!json_text.contains(&token_text));

    let removed = auth::logout(&store, "default").expect("logout");
    assert!(removed.removed);
    assert_eq!(removed.profile, "default");
    let removed_again = auth::logout(&store, "default").expect("logout again");
    assert!(!removed_again.removed);
}

#[tokio::test]
async fn login_with_wrong_token_fails_without_saving() {
    let standin = RceStandIn::start().await;
    let store = MemoryStore::default();
    let options = options_for(&standin);
    let now = UNIX_EPOCH + Duration::from_secs(NOW_SECS);

    let err = auth::login(Secret::new("wrong-made-up-token"), &store, &options, now)
        .await
        .expect_err("wrong token refused");
    assert_eq!(err.kind(), ErrorKind::Auth);
    assert!(store.load("default").expect("load store").is_none());
}

#[tokio::test]
async fn login_with_expired_jwt_sends_no_request() {
    let standin = RceStandIn::start().await;
    let store = MemoryStore::default();
    let options = options_for(&standin);
    let now = UNIX_EPOCH + Duration::from_secs(NOW_SECS);
    let expired = make_jwt(NOW_SECS - DAY_SECS);
    standin.accept_token(&expired);

    let err = auth::login(Secret::new(expired), &store, &options, now)
        .await
        .expect_err("expired token refused");
    assert_eq!(err.kind(), ErrorKind::Auth);
    assert!(standin.requests().is_empty());
    assert!(store.load("default").expect("load store").is_none());
}

#[tokio::test]
async fn login_with_soon_jwt_and_status_source() {
    let standin = RceStandIn::start().await;
    let store = MemoryStore::default();
    let options = options_for(&standin);
    let now = UNIX_EPOCH + Duration::from_secs(NOW_SECS);
    let soon = make_jwt(NOW_SECS + 3 * DAY_SECS);
    standin.accept_token(&soon);

    let login_status = auth::login(Secret::new(soon.clone()), &store, &options, now)
        .await
        .expect("soon login succeeds");
    assert_eq!(login_status.token.state, ExpiryState::Soon);
    assert_eq!(login_status.token.days_left, Some(3));

    let checked = auth::status(
        ResolvedToken {
            token: Secret::new(soon.clone()),
            source: TokenSource::Environment,
        },
        &options,
        now,
    )
    .await
    .expect("status succeeds");
    assert_eq!(checked.source, TokenSource::Environment);
    assert_eq!(checked.token.state, ExpiryState::Soon);
    assert!(!format!("{checked:?}").contains(&soon));
    assert!(!serde_json::to_string(&checked).unwrap().contains(&soon));
}
