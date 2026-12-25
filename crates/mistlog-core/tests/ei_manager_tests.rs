use std::fmt::Write as _;
use std::io::{Cursor, Write};
use std::path::PathBuf;

use mistlog_core::constants::{EI_DOTNET_DLL, EI_VERSION_FILE, EI_WINDOWS_EXE};
use mistlog_core::{AppConfig, EiManager, EiReleaseInfo, MistLogError};
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let mut out = String::with_capacity(64);
    for byte in hasher.finalize() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn build_zip(
    entries: &[(&str, &[u8])],
) -> std::result::Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, body) in entries {
            writer.start_file(*name, opts)?;
            writer.write_all(body)?;
        }
        writer.finish()?;
    }
    Ok(cursor.into_inner())
}

fn no_proxy_manager(
    ei_dir: PathBuf,
    api_base_url: &str,
) -> std::result::Result<EiManager, reqwest::Error> {
    let http = reqwest::Client::builder().no_proxy().build()?;
    Ok(EiManager::with_client(ei_dir, api_base_url, http))
}

#[tokio::test]
async fn checks_latest_release_verifies_sha256_and_extracts_atomically() {
    let server = MockServer::start().await;
    let zip_bytes =
        build_zip(&[(EI_WINDOWS_EXE, b"fake-exe"), (EI_DOTNET_DLL, b"fake-dll")]).unwrap();
    let digest = sha256_hex(&zip_bytes);

    let release_json = serde_json::json!({
        "tag_name": "v3.34.1.0",
        "assets": [
            {
                "name": "GW2EICLI.zip",
                "browser_download_url": format!("{}/download/GW2EICLI.zip", server.uri()),
                "size": zip_bytes.len(),
                "digest": format!("sha256:{digest}")
            }
        ]
    });

    Mock::given(method("GET"))
        .and(path(
            "/repos/baaron4/GW2-Elite-Insights-Parser/releases/latest",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(release_json))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/download/GW2EICLI.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(zip_bytes))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let ei_dir = dir.path().join("ei");
    let mgr = no_proxy_manager(ei_dir.clone(), &server.uri()).unwrap();

    let release = mgr
        .check_latest_release(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(release.tag_name, "v3.34.1.0");
    assert_eq!(release.sha256_digest.as_deref(), Some(digest.as_str()));

    let exe = mgr
        .install_or_update(&release, CancellationToken::new())
        .await
        .unwrap();
    assert!(exe.is_file());
    assert_eq!(mgr.installed_version().as_deref(), Some("v3.34.1.0"));
    assert_eq!(
        std::fs::read_to_string(ei_dir.join(EI_VERSION_FILE))
            .unwrap()
            .trim(),
        "v3.34.1.0"
    );
    assert_eq!(mgr.resolve_executable(&AppConfig::default()), Some(exe));
}

#[tokio::test]
async fn failed_update_preserves_existing_install_and_valid_update_replaces_it() {
    let server = MockServer::start().await;
    let good_zip = build_zip(&[(EI_DOTNET_DLL, b"v2-dll"), (EI_WINDOWS_EXE, b"v2-exe")]).unwrap();
    let good_digest = sha256_hex(&good_zip);

    Mock::given(method("GET"))
        .and(path("/download/GW2EICLI.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(good_zip))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let ei_dir = dir.path().join("ei");
    std::fs::create_dir_all(&ei_dir).unwrap();
    std::fs::write(ei_dir.join(EI_VERSION_FILE), "v3.33.0.0\n").unwrap();
    std::fs::write(ei_dir.join(EI_DOTNET_DLL), b"v1-dll").unwrap();

    let mgr = no_proxy_manager(ei_dir.clone(), &server.uri()).unwrap();

    let bad_release = EiReleaseInfo {
        tag_name: "v3.34.1.0".to_owned(),
        asset_url: format!("{}/download/GW2EICLI.zip", server.uri()),
        asset_size: 64,
        sha256_digest: Some("f".repeat(64)),
    };
    assert!(matches!(
        mgr.install_or_update(&bad_release, CancellationToken::new())
            .await,
        Err(MistLogError::DigestMismatch { .. })
    ));
    assert_eq!(mgr.installed_version().as_deref(), Some("v3.33.0.0"));
    assert_eq!(
        std::fs::read(ei_dir.join(EI_DOTNET_DLL)).unwrap(),
        b"v1-dll"
    );

    let good_release = EiReleaseInfo {
        sha256_digest: Some(good_digest),
        ..bad_release
    };
    mgr.install_or_update(&good_release, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(mgr.installed_version().as_deref(), Some("v3.34.1.0"));
    assert_eq!(
        std::fs::read(ei_dir.join(EI_DOTNET_DLL)).unwrap(),
        b"v2-dll"
    );
    assert!(!dir.path().join("ei.backup").exists());
    assert!(!dir.path().join("ei.staging").exists());
}

#[tokio::test]
async fn rejects_sha256_digest_mismatch() {
    let server = MockServer::start().await;
    let zip_bytes = build_zip(&[(EI_DOTNET_DLL, b"tampered")]).unwrap();

    Mock::given(method("GET"))
        .and(path("/download/GW2EICLI.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(zip_bytes))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let ei_dir = dir.path().join("ei");
    let mgr = no_proxy_manager(ei_dir.clone(), &server.uri()).unwrap();

    let release = EiReleaseInfo {
        tag_name: "v3.34.1.0".to_owned(),
        asset_url: format!("{}/download/GW2EICLI.zip", server.uri()),
        asset_size: 100,
        sha256_digest: Some("0".repeat(64)),
    };

    let err = mgr
        .install_or_update(&release, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::DigestMismatch { .. }));
    assert!(!ei_dir.exists());
}

#[tokio::test]
async fn rejects_zip_slip_archive_entries() {
    let server = MockServer::start().await;
    let malicious_zip = build_zip(&[("../escape.txt", b"boom")]).unwrap();

    Mock::given(method("GET"))
        .and(path("/download/GW2EICLI.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(malicious_zip))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let ei_dir = dir.path().join("ei");
    let mgr = no_proxy_manager(ei_dir.clone(), &server.uri()).unwrap();

    let release = EiReleaseInfo {
        tag_name: "v3.34.1.0".to_owned(),
        asset_url: format!("{}/download/GW2EICLI.zip", server.uri()),
        asset_size: 100,
        sha256_digest: None,
    };

    let err = mgr
        .install_or_update(&release, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::Zip(_)));
    assert!(!dir.path().join("escape.txt").exists());
    assert!(!ei_dir.exists());
}

#[tokio::test]
async fn reports_missing_asset_and_http_errors() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/repos/baaron4/GW2-Elite-Insights-Parser/releases/latest"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "tag_name": "v3.34.1.0",
            "assets": [{ "name": "other.zip", "browser_download_url": "http://example.invalid/other.zip" }]
        })))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let mgr = no_proxy_manager(dir.path().join("ei"), &server.uri()).unwrap();
    let err = mgr
        .check_latest_release(CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::EiReleaseAssetMissing(_)));
}

#[tokio::test]
async fn returns_cancelled_when_token_is_already_cancelled() {
    let dir = tempdir().unwrap();
    let mgr = no_proxy_manager(dir.path().join("ei"), "http://127.0.0.1:1").unwrap();
    let token = CancellationToken::new();
    token.cancel();

    let err = mgr.check_latest_release(token).await.unwrap_err();
    assert!(matches!(err, MistLogError::Cancelled));
}
