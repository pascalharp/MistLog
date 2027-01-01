use std::fmt::Write as _;
use std::fs;
use std::io::{Cursor, Write as _};

use mistlog_core::constants::{DOTNET_VERSION_FILE, DOTNET_WINDOWS_EXE};
use mistlog_core::{DotNetManager, MistLogError};
use serde_json::json;
use sha2::{Digest, Sha512};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn no_proxy_client() -> std::result::Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder().no_proxy().build()
}

fn sha512_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha512::new();
    hasher.update(bytes);
    let mut out = String::with_capacity(128);
    for b in hasher.finalize() {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn make_zip(entries: &[(&str, &[u8])]) -> std::result::Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, content) in entries {
            writer.start_file(*name, options)?;
            writer.write_all(content)?;
        }
        writer.finish()?;
    }
    Ok(cursor.into_inner())
}

fn releases_json(version: &str, url: &str, hash: &str) -> serde_json::Value {
    json!({
        "channel-version": "10.0",
        "latest-runtime": version,
        "releases": [
            {
                "runtime": {
                    "version": version,
                    "files": [
                        {
                            "name": "dotnet-runtime-win-x64.exe",
                            "rid": "win-x64",
                            "url": "https://example.invalid/ignore.exe",
                            "hash": "0".repeat(128)
                        },
                        {
                            "name": "dotnet-runtime-win-x64.zip",
                            "rid": "win-x64",
                            "url": url,
                            "hash": hash
                        }
                    ]
                }
            }
        ]
    })
}

#[tokio::test]
async fn checks_latest_release_verifies_sha512_and_extracts_atomically() {
    let server = MockServer::start().await;
    let zip_bytes = make_zip(&[
        (DOTNET_WINDOWS_EXE, b"fake-dotnet-host"),
        ("shared/Microsoft.NETCore.App/10.0.16/coreclr.dll", b"clr"),
    ])
    .unwrap();
    let digest = sha512_hex(&zip_bytes);

    Mock::given(method("GET"))
        .and(path("/releases.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(releases_json(
            "10.0.16",
            &format!("{}/dotnet-runtime-win-x64.zip", server.uri()),
            &digest,
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/dotnet-runtime-win-x64.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(zip_bytes))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let dotnet_dir = dir.path().join("dotnet");
    let mgr = DotNetManager::with_client(
        dotnet_dir.clone(),
        &format!("{}/releases.json", server.uri()),
        no_proxy_client().unwrap(),
    );

    let release = mgr
        .check_latest_release(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(release.version, "10.0.16");
    assert_eq!(release.sha512_hash, digest);

    let installed = mgr
        .install_or_update(&release, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(installed, dotnet_dir);
    assert!(mgr.has_managed_install());
    assert_eq!(mgr.managed_version().as_deref(), Some("10.0.16"));
    assert_eq!(
        fs::read_to_string(dotnet_dir.join(DOTNET_VERSION_FILE))
            .unwrap()
            .trim(),
        "10.0.16"
    );
    assert!(dotnet_dir.join(DOTNET_WINDOWS_EXE).is_file());
    assert!(!dir.path().join("dotnet.download.zip").exists());
    assert!(!dir.path().join("dotnet.staging").exists());
}

#[tokio::test]
async fn rejects_sha512_digest_mismatch() {
    let server = MockServer::start().await;
    let zip_bytes = make_zip(&[(DOTNET_WINDOWS_EXE, b"payload")]).unwrap();
    let wrong_hash = "a".repeat(128);

    Mock::given(method("GET"))
        .and(path("/releases.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(releases_json(
            "10.0.16",
            &format!("{}/dotnet-runtime-win-x64.zip", server.uri()),
            &wrong_hash,
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/dotnet-runtime-win-x64.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(zip_bytes))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let dotnet_dir = dir.path().join("dotnet");
    let mgr = DotNetManager::with_client(
        dotnet_dir.clone(),
        &format!("{}/releases.json", server.uri()),
        no_proxy_client().unwrap(),
    );

    let release = mgr
        .check_latest_release(CancellationToken::new())
        .await
        .unwrap();
    let err = mgr
        .install_or_update(&release, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::DigestMismatch { .. }));
    assert!(!mgr.has_managed_install());
    assert!(!dir.path().join("dotnet.download.zip").exists());
}

#[tokio::test]
async fn rejects_zip_slip_archive_entries() {
    let server = MockServer::start().await;
    let zip_bytes = make_zip(&[("../escape.dll", b"evil")]).unwrap();
    let digest = sha512_hex(&zip_bytes);

    Mock::given(method("GET"))
        .and(path("/releases.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(releases_json(
            "10.0.16",
            &format!("{}/dotnet-runtime-win-x64.zip", server.uri()),
            &digest,
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/dotnet-runtime-win-x64.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(zip_bytes))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let mgr = DotNetManager::with_client(
        dir.path().join("dotnet"),
        &format!("{}/releases.json", server.uri()),
        no_proxy_client().unwrap(),
    );
    let release = mgr
        .check_latest_release(CancellationToken::new())
        .await
        .unwrap();
    let err = mgr
        .install_or_update(&release, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::Zip(_)));
    assert!(!dir.path().join("escape.dll").exists());
}

#[tokio::test]
async fn failed_update_preserves_existing_install() {
    let server = MockServer::start().await;
    let bad_zip = make_zip(&[("../bad.dll", b"evil")]).unwrap();
    let bad_hash = sha512_hex(&bad_zip);

    Mock::given(method("GET"))
        .and(path("/releases.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(releases_json(
            "10.0.17",
            &format!("{}/bad.zip", server.uri()),
            &bad_hash,
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/bad.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(bad_zip))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let dotnet_dir = dir.path().join("dotnet");
    fs::create_dir_all(&dotnet_dir).unwrap();
    fs::write(dotnet_dir.join(DOTNET_WINDOWS_EXE), b"v10.0.16").unwrap();
    fs::write(dotnet_dir.join(DOTNET_VERSION_FILE), "10.0.16\n").unwrap();

    let mgr = DotNetManager::with_client(
        dotnet_dir.clone(),
        &format!("{}/releases.json", server.uri()),
        no_proxy_client().unwrap(),
    );
    let release = mgr
        .check_latest_release(CancellationToken::new())
        .await
        .unwrap();
    let err = mgr
        .install_or_update(&release, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::Zip(_)));
    assert_eq!(mgr.managed_version().as_deref(), Some("10.0.16"));
    assert_eq!(
        fs::read(dotnet_dir.join(DOTNET_WINDOWS_EXE)).unwrap(),
        b"v10.0.16"
    );
}

#[tokio::test]
async fn reports_missing_win_x64_zip_asset_and_cancellation() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/releases.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "channel-version": "10.0",
            "latest-runtime": "10.0.16",
            "releases": [
                {
                    "runtime": {
                        "version": "10.0.16",
                        "files": [
                            {
                                "name": "dotnet-runtime-linux-x64.tar.gz",
                                "rid": "linux-x64",
                                "url": "https://example.invalid/linux.tar.gz",
                                "hash": "0".repeat(128)
                            }
                        ]
                    }
                }
            ]
        })))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let mgr = DotNetManager::with_client(
        dir.path().join("dotnet"),
        &format!("{}/releases.json", server.uri()),
        no_proxy_client().unwrap(),
    );
    let err = mgr
        .check_latest_release(CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::DotNetReleaseAssetMissing(_)));

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let cancel_err = mgr.check_latest_release(cancelled).await.unwrap_err();
    assert!(matches!(cancel_err, MistLogError::Cancelled));
}

#[tokio::test]
async fn rejects_malformed_sha512_metadata_and_parses_prerelease_versions() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/bad-hash.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(releases_json(
            "10.0.16",
            &format!("{}/dotnet.zip", server.uri()),
            "not-a-valid-sha512",
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/prerelease.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(releases_json(
            "10.0.17-rc.1",
            &format!("{}/dotnet.zip", server.uri()),
            &"b".repeat(128),
        )))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let bad_mgr = DotNetManager::with_client(
        dir.path().join("dotnet"),
        &format!("{}/bad-hash.json", server.uri()),
        no_proxy_client().unwrap(),
    );
    let err = bad_mgr
        .check_latest_release(CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, MistLogError::DotNetReleaseAssetMissing(_)));

    let pre_mgr = DotNetManager::with_client(
        dir.path().join("dotnet"),
        &format!("{}/prerelease.json", server.uri()),
        no_proxy_client().unwrap(),
    );
    let rel = pre_mgr
        .check_latest_release(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(rel.version, "10.0.17-rc.1");
}
