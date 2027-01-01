use std::time::Duration;

use mistlog_core::{MistLogError, WingmanClient};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn make_wingman_client(base_url: String) -> WingmanClient {
    #[allow(clippy::unwrap_used)]
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    WingmanClient::with_client(base_url, http)
}

#[tokio::test]
async fn check_upload_permalink_parses_valid_slug_and_builds_https_url() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/checkUploadSuccessfulWithLog"))
        .and(body_string_contains("file=20261202-230138.zevtc"))
        .and(body_string_contains("filesize=12345"))
        .and(body_string_contains("bossID=43488"))
        .and(body_string_contains("account=Tester.1234"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "success": true,
            "log": { "html": "20261202-230138_ht_cm_kill" }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = make_wingman_client(server.uri());
    let url = client
        .check_upload_permalink(
            "20261202-230138.zevtc",
            12345,
            43488,
            "Tester.1234",
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        url.as_deref(),
        Some("https://gw2wingman.nevermindcreations.de/log/20261202-230138_ht_cm_kill")
    );
}

#[tokio::test]
async fn check_upload_permalink_returns_none_when_not_yet_indexed_and_rejects_bad_slug() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/checkUploadSuccessfulWithLog"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "success": false,
            "error": "not found"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = make_wingman_client(server.uri());
    let none = client
        .check_upload_permalink(
            "missing.zevtc",
            100,
            15438,
            "Tester.1234",
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(none, None);

    for bad_slug in ["../evil", "a/b", "bad\\slug", "has space", ""] {
        let bad_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/checkUploadSuccessfulWithLog"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "success": true,
                "log": { "html": bad_slug }
            })))
            .expect(1)
            .mount(&bad_server)
            .await;

        let bad_client = make_wingman_client(bad_server.uri());
        let res = bad_client
            .check_upload_permalink(
                "bad.zevtc",
                100,
                15438,
                "Tester.1234",
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(res, None, "should reject unsafe slug: {bad_slug:?}");
    }
}

#[tokio::test]
async fn poll_upload_permalink_retries_until_available_and_respects_cancellation() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/checkUploadSuccessfulWithLog"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "success": false
        })))
        .up_to_n_times(2)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/checkUploadSuccessfulWithLog"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "success": true,
            "log": { "html": "ready_slug" }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = make_wingman_client(server.uri());
    let url = client
        .poll_upload_permalink(
            "pull.zevtc",
            512,
            15438,
            "Tester.1234",
            3,
            Duration::from_millis(10),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        url.as_deref(),
        Some("https://gw2wingman.nevermindcreations.de/log/ready_slug")
    );

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let err = client
        .poll_upload_permalink(
            "pull.zevtc",
            512,
            15438,
            "Tester.1234",
            3,
            Duration::from_millis(10),
            cancelled,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::Cancelled));
}

#[tokio::test]
async fn rejects_query_fragment_or_control_char_slugs_and_recovers_from_transient_502() {
    for injected_slug in [
        "valid?redirect=https://evil.example",
        "valid#fragment",
        "valid%2f..%2fadmin",
        "valid\u{0007}ctrl",
        ".hidden",
        "trailing.",
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/checkUploadSuccessfulWithLog"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "success": true,
                "log": { "html": injected_slug }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = make_wingman_client(server.uri());
        let res = client
            .check_upload_permalink("a.zevtc", 64, 15438, "Acc.1234", CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(res, None, "accepted unsafe slug: {injected_slug:?}");
    }

    let retry_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/checkUploadSuccessfulWithLog"))
        .respond_with(ResponseTemplate::new(502))
        .up_to_n_times(1)
        .mount(&retry_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/checkUploadSuccessfulWithLog"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "success": true,
            "log": { "html": "20261231-vg_kill" }
        })))
        .expect(1)
        .mount(&retry_server)
        .await;

    let client = make_wingman_client(retry_server.uri());
    let url = client
        .poll_upload_permalink(
            "a.zevtc",
            64,
            15438,
            "Acc.1234",
            2,
            Duration::from_millis(5),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        url.as_deref(),
        Some("https://gw2wingman.nevermindcreations.de/log/20261231-vg_kill")
    );
}
