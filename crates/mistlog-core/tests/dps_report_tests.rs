use std::fs;

use mistlog_core::{DpsReportClient, DpsReportUploadOptions, EncounterCategory, MistLogError};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{body_string_contains, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[allow(clippy::unwrap_used)]
fn write_dummy_log(dir: &std::path::Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let p = dir.join(name);
    fs::write(&p, bytes).unwrap();
    p
}

fn make_test_client(primary: String, fallback: Option<String>) -> DpsReportClient {
    #[allow(clippy::unwrap_used)]
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    DpsReportClient::with_client(primary, fallback, http)
}

#[tokio::test]
async fn uploads_multipart_log_and_parses_result() {
    let primary = MockServer::start().await;
    let fallback = MockServer::start().await;
    let dir = tempdir().unwrap();
    let log_path = write_dummy_log(dir.path(), "pull.zevtc", b"EVTC-DUMMY-PAYLOAD");

    Mock::given(method("POST"))
        .and(path("/uploadContent"))
        .and(query_param("json", "1"))
        .and(query_param("generator", "ei"))
        .and(query_param_is_missing("userToken"))
        .and(query_param_is_missing("anonymous"))
        .and(query_param_is_missing("detailedwvw"))
        .and(body_string_contains("name=\"file\""))
        .and(body_string_contains("filename=\"pull.zevtc\""))
        .and(body_string_contains("EVTC-DUMMY-PAYLOAD"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "error": null,
            "id": "abc123",
            "permalink": "https://dps.report/abc123-20261231-120000_boss",
            "encounter": {
                "boss": "Harvest Temple",
                "success": true
            }
        })))
        .expect(1)
        .mount(&primary)
        .await;

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&fallback)
        .await;

    let client = make_test_client(primary.uri(), Some(fallback.uri()));
    let res = client
        .upload_log(
            &log_path,
            EncounterCategory::Strike,
            &DpsReportUploadOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        res.permalink,
        "https://dps.report/abc123-20261231-120000_boss"
    );
    assert_eq!(res.id.as_deref(), Some("abc123"));
    assert_eq!(res.boss_name.as_deref(), Some("Harvest Temple"));
    assert_eq!(res.success, Some(true));
}

#[tokio::test]
async fn forwards_token_anonymous_and_gates_detailed_wvw_by_category() {
    let server = MockServer::start().await;
    let dir = tempdir().unwrap();
    let wvw_log = write_dummy_log(dir.path(), "wvw.zevtc", b"WVW-BYTES");
    let raid_log = write_dummy_log(dir.path(), "raid.zevtc", b"RAID-BYTES");

    Mock::given(method("POST"))
        .and(path("/uploadContent"))
        .and(query_param("userToken", "tok_test_26chars"))
        .and(query_param("anonymous", "1"))
        .and(query_param("detailedwvw", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "permalink": "https://dps.report/wvw-ok"
        })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/uploadContent"))
        .and(query_param("userToken", "tok_test_26chars"))
        .and(query_param("anonymous", "1"))
        .and(query_param_is_missing("detailedwvw"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "permalink": "https://dps.report/raid-ok"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let opts = DpsReportUploadOptions {
        user_token: Some("tok_test_26chars".to_owned()),
        anonymous: true,
        detailed_wvw: true,
    };
    let debug_str = format!("{opts:?}");
    assert!(!debug_str.contains("tok_test_26chars"));
    assert!(debug_str.contains("<redacted>"));

    let client = make_test_client(server.uri(), None);
    let wvw_res = client
        .upload_log(
            &wvw_log,
            EncounterCategory::WvW,
            &opts,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(wvw_res.permalink, "https://dps.report/wvw-ok");

    let raid_res = client
        .upload_log(
            &raid_log,
            EncounterCategory::Raid,
            &opts,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(raid_res.permalink, "https://dps.report/raid-ok");
}

#[tokio::test]
async fn fails_over_to_fallback_on_5xx() {
    let primary = MockServer::start().await;
    let fallback = MockServer::start().await;
    let dir = tempdir().unwrap();
    let log_path = write_dummy_log(dir.path(), "retry.zevtc", b"RETRY-DATA");

    Mock::given(method("POST"))
        .and(path("/uploadContent"))
        .respond_with(ResponseTemplate::new(503).set_body_string("upstream unavailable"))
        .expect(1)
        .mount(&primary)
        .await;

    Mock::given(method("POST"))
        .and(path("/uploadContent"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "permalink": "https://dps.report/recovered"
        })))
        .expect(1)
        .mount(&fallback)
        .await;

    let client = make_test_client(primary.uri(), Some(fallback.uri()));
    let res = client
        .upload_log(
            &log_path,
            EncounterCategory::Raid,
            &DpsReportUploadOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(res.permalink, "https://dps.report/recovered");
}

#[tokio::test]
async fn does_not_fail_over_on_429_rate_limit() {
    let primary = MockServer::start().await;
    let fallback = MockServer::start().await;
    let dir = tempdir().unwrap();
    let log_path = write_dummy_log(dir.path(), "limited.zevtc", b"DATA");

    Mock::given(method("POST"))
        .and(path("/uploadContent"))
        .respond_with(ResponseTemplate::new(429))
        .expect(1)
        .mount(&primary)
        .await;

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&fallback)
        .await;

    let client = make_test_client(primary.uri(), Some(fallback.uri()));
    let err = client
        .upload_log(
            &log_path,
            EncounterCategory::Raid,
            &DpsReportUploadOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::RateLimited));
}

#[tokio::test]
async fn does_not_fail_over_on_403_and_redacts_token_in_error() {
    let primary = MockServer::start().await;
    let fallback = MockServer::start().await;
    let dir = tempdir().unwrap();
    let log_path = write_dummy_log(dir.path(), "forbidden.zevtc", b"DATA");

    Mock::given(method("POST"))
        .and(path("/uploadContent"))
        .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
            "error": "invalid token secret_tok_123 supplied"
        })))
        .expect(1)
        .mount(&primary)
        .await;

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&fallback)
        .await;

    let client = make_test_client(primary.uri(), Some(fallback.uri()));
    let opts = DpsReportUploadOptions {
        user_token: Some("secret_tok_123".to_owned()),
        ..DpsReportUploadOptions::default()
    };
    let err = client
        .upload_log(
            &log_path,
            EncounterCategory::Raid,
            &opts,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(matches!(err, MistLogError::UploadFailed(_)));
    assert!(!msg.contains("secret_tok_123"));
    assert!(msg.contains("<redacted>"));
}

#[tokio::test]
async fn rejects_empty_file_and_respects_cancellation() {
    let server = MockServer::start().await;
    let dir = tempdir().unwrap();
    let empty_log = write_dummy_log(dir.path(), "empty.zevtc", b"");
    let valid_log = write_dummy_log(dir.path(), "valid.zevtc", b"BYTES");

    let client = make_test_client(server.uri(), None);
    let err = client
        .upload_log(
            &empty_log,
            EncounterCategory::Raid,
            &DpsReportUploadOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::UploadFailed(_)));

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let err = client
        .upload_log(
            &valid_log,
            EncounterCategory::Raid,
            &DpsReportUploadOptions::default(),
            cancelled,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::Cancelled));
}

#[tokio::test]
async fn get_user_token_succeeds_and_fails_over_on_500() {
    let primary = MockServer::start().await;
    let fallback = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/getUserToken"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&primary)
        .await;

    Mock::given(method("GET"))
        .and(path("/getUserToken"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "userToken": "abcdef0123456789abcdef0123"
        })))
        .expect(1)
        .mount(&fallback)
        .await;

    let client = make_test_client(primary.uri(), Some(fallback.uri()));
    let token = client
        .get_user_token(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(token, "abcdef0123456789abcdef0123");
}

#[tokio::test]
async fn gates_detailed_wvw_at_50mb_and_rejects_over_100mb() {
    let server = MockServer::start().await;
    let dir = tempdir().unwrap();

    let over_50mb = dir.path().join("wvw_51mb.zevtc");
    let f51 = fs::File::create(&over_50mb).unwrap();
    f51.set_len(mistlog_core::constants::DPS_REPORT_DETAILED_WVW_MAX_BYTES + 1)
        .unwrap();

    let over_100mb = dir.path().join("huge_101mb.zevtc");
    let f101 = fs::File::create(&over_100mb).unwrap();
    f101.set_len(mistlog_core::constants::DPS_REPORT_MAX_FILE_BYTES + 1)
        .unwrap();

    Mock::given(method("POST"))
        .and(path("/uploadContent"))
        .and(query_param_is_missing("detailedwvw"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "permalink": "https://dps.report/large-wvw"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = make_test_client(server.uri(), None);
    let opts = DpsReportUploadOptions {
        user_token: None,
        anonymous: false,
        detailed_wvw: true,
    };

    let ok = client
        .upload_log(
            &over_50mb,
            EncounterCategory::WvW,
            &opts,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(ok.permalink, "https://dps.report/large-wvw");

    let err = client
        .upload_log(
            &over_100mb,
            EncounterCategory::WvW,
            &opts,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::UploadFailed(msg) if msg.contains("100 MB")));
}

#[tokio::test]
async fn rejects_untrusted_or_non_https_permalinks() {
    for bad_link in [
        "file:///C:/Windows/System32/calc.exe",
        "http://dps.report/plaintext-downgrade",
        "https://evil.example.com/phish",
        "",
    ] {
        let server = MockServer::start().await;
        let dir = tempdir().unwrap();
        let log_path = write_dummy_log(dir.path(), "pull.zevtc", b"EVTC");

        Mock::given(method("POST"))
            .and(path("/uploadContent"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "permalink": bad_link
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = make_test_client(server.uri(), None);
        let err = client
            .upload_log(
                &log_path,
                EncounterCategory::Raid,
                &DpsReportUploadOptions::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, MistLogError::UploadFailed(_)),
            "accepted unsafe permalink: {bad_link}"
        );
    }
}

#[tokio::test]
async fn handles_200_json_error_without_failover_and_redacts_trimmed_token() {
    let primary = MockServer::start().await;
    let fallback = MockServer::start().await;
    let dir = tempdir().unwrap();
    let log_path = write_dummy_log(dir.path(), "corrupt.zevtc", b"NOT-EVTC");

    Mock::given(method("POST"))
        .and(path("/uploadContent"))
        .and(query_param("userToken", "tok_padded_secret"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "error": "Upload failed for tok_padded_secret: unsupported evtc version"
        })))
        .expect(1)
        .mount(&primary)
        .await;

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&fallback)
        .await;

    let client = make_test_client(primary.uri(), Some(fallback.uri()));
    let opts = DpsReportUploadOptions {
        user_token: Some("  tok_padded_secret \n".to_owned()),
        ..DpsReportUploadOptions::default()
    };

    let err = client
        .upload_log(
            &log_path,
            EncounterCategory::Raid,
            &opts,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    let rendered = err.to_string();
    assert!(!rendered.contains("tok_padded_secret"));
    assert!(rendered.contains("<redacted>"));
}
