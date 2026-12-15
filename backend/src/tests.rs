//! The test app deliberately never starts a discovery or flashing worker.
use super::*;
use crate::usb::{FlashEvent, Port};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use chrono::TimeDelta;
use serde_json::{Value, json};
use serialport::UsbPortInfo;
use std::{fs, path::Path};
use tempfile::TempDir;
use tower::ServiceExt;

const HOST: &str = "127.0.0.1:8787";

fn fixture() -> Result<(TempDir, App)> {
    let dir = tempfile::tempdir()?;
    let state = State::load(dir.path().to_owned())?;
    Ok((dir, App::new(state)))
}

fn port(path: &str) -> Port {
    Port {
        path: path.into(),
        usb: UsbPortInfo {
            vid: 0x10c4,
            pid: 0xea60,
            serial_number: Some(path.into()),
            manufacturer: None,
            product: None,
        },
    }
}

fn select_fixture(state: &mut State) -> Result<()> {
    let dir = state.settings.package_scan_dir.join("board");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("image.bin"), b"firmware")?;
    let manifest = dir.join(firmware::MANIFEST);
    fs::write(
        &manifest,
        json!({
            "name":"Test board","version":"1.2","chip":"esp32",
            "parts":[[0,"image.bin"]]
        })
        .to_string(),
    )?;
    state.select(firmware::load(&manifest)?)?;
    state.catalog = firmware::scan(&state.settings.package_scan_dir)?;
    Ok(())
}

async fn send(app: &App, request: Request<Body>) -> Result<(u16, Value)> {
    let server = api::router(app.clone(), HOST.parse()?);
    let response = server.oneshot(request).await?;
    let status = response.status().as_u16();
    let data = to_bytes(response.into_body(), 8 * 1024 * 1024).await?;
    Ok((
        status,
        serde_json::from_slice(&data)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&data).into_owned())),
    ))
}

async fn post(app: &App, path: &str, data: Value) -> Result<(u16, Value)> {
    send(
        app,
        Request::post(path)
            .header("host", HOST)
            .header("origin", format!("http://{HOST}"))
            .header("content-type", "application/json")
            .body(Body::from(data.to_string()))?,
    )
    .await
}

async fn upload(app: &App, files: &[(&str, &[u8])]) -> Result<(u16, Value)> {
    let mut data = Vec::new();
    for (name, bytes) in files {
        data.extend_from_slice(format!("--devicebreeder\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
        data.extend_from_slice(bytes);
        data.extend_from_slice(b"\r\n");
    }
    data.extend_from_slice(b"--devicebreeder--\r\n");
    send(
        app,
        Request::post("/api/packages/import")
            .header("host", HOST)
            .header(
                "content-type",
                "multipart/form-data; boundary=devicebreeder",
            )
            .body(Body::from(data))?,
    )
    .await
}

#[tokio::test]
async fn loopback_and_same_origin_required_for_api_and_websocket() -> Result<()> {
    let (_dir, app) = fixture()?;
    assert!(serve("0.0.0.0", 0).await.is_err());
    for url in ["/api/state", "/ws", "/api/devices/flash-all"] {
        for (header, value) in [
            ("origin", "http://localhost:9999"),
            ("origin", "null"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-site", "same-site"),
        ] {
            let (status, _) = send(
                &app,
                Request::get(url)
                    .header("host", HOST)
                    .header(header, value)
                    .body(Body::empty())?,
            )
            .await?;
            assert_eq!(status, 403);
        }
        let (status, _) = send(
            &app,
            Request::get(url)
                .header("host", "unauthorized.example:8787")
                .body(Body::empty())?,
        )
        .await?;
        assert_eq!(status, 403);
    }
    let (status, index) = send(
        &app,
        Request::get("/").header("host", HOST).body(Body::empty())?,
    )
    .await?;
    assert_eq!(status, 200);
    assert!(index.as_str().unwrap().contains("DeviceBreeder"));
    let (status, snapshot) = send(
        &app,
        Request::get("/api/state")
            .header("host", HOST)
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(snapshot["health"]["active_jobs"], 0);
    assert_eq!(snapshot["history"], json!([]));
    Ok(())
}

#[tokio::test]
async fn browser_import_disarms_restores_and_archives_without_queuing() -> Result<()> {
    let (dir, app) = fixture()?;
    let manifest =
        br#"{"name":"Factory","version":"42","chip":"esp32","parts":[[0,"assets/app.bin"]]}"#;
    let files = [
        ("build/devicebreeder-package.json", manifest.as_slice()),
        ("build/assets/app.bin", b"app".as_slice()),
    ];
    let (code, first) = upload(&app, &files).await?;
    assert_eq!(code, 200, "{first}");
    assert_eq!(first["created"], true);
    let path = first["package"]["manifest_path"].as_str().unwrap();
    let (code, _) = post(
        &app,
        "/api/settings",
        json!({"auto_flash":true,"erase_all_override":true}),
    )
    .await?;
    assert_eq!(code, 200);
    assert!(app.state().settings.auto_flash);
    let (code, again) = upload(&app, &files).await?;
    assert_eq!(code, 200, "{again}");
    assert_eq!(again["created"], false);
    let snapshot = app.state().snapshot();
    assert_eq!(snapshot["settings"]["auto_flash"], false);
    assert!(snapshot["settings"]["erase_all_override"].is_null());
    assert_eq!(snapshot["health"]["queued_jobs"], 0);
    app.state().settings.auto_flash = true;
    let (code, _) = upload(&app, &[("bad.zip", b"not a zip")]).await?;
    assert_eq!(code, 400);
    assert!(!app.state().settings.auto_flash);
    assert_eq!(app.state().snapshot()["package"]["manifest_path"], path);
    let restored = App::new(State::load(dir.path().to_owned())?);
    assert_eq!(
        restored.state().snapshot()["package"]["manifest_path"],
        path
    );
    let (code, deleted) = post(&restored, "/api/packages/delete", json!({"path":path})).await?;
    assert_eq!(code, 200, "{deleted}");
    assert!(Path::new(deleted["recovery_path"].as_str().unwrap()).exists());
    assert!(!Path::new(path).exists());
    assert!(State::load(dir.path().to_owned())?.package.is_none());
    Ok(())
}

#[tokio::test]
async fn invalid_settings_paths_and_busy_mutations_are_rejected() -> Result<()> {
    let (dir, app) = fixture()?;
    select_fixture(&mut app.state())?;
    for settings in [
        json!({"auto_flash":"true"}),
        json!({"erase_all_override":1}),
        json!({"max_parallel":0}),
        json!({"poll_interval":-1}),
        json!({"baud_override":1199}),
        json!({"last_package_path":"other.json"}),
    ] {
        assert_eq!(post(&app, "/api/settings", settings).await?.0, 400);
    }
    let outside = dir.path().join(firmware::MANIFEST);
    fs::write(&outside, b"{}")?;
    for path in [
        "/api/package/select",
        "/api/packages/validate",
        "/api/packages/delete",
    ] {
        assert_eq!(post(&app, path, json!({"path":outside})).await?.0, 400);
    }
    app.state().reconcile(vec![port("one")]);
    let id = app.state().devices.keys().next().unwrap().clone();
    assert_eq!(
        post(
            &app,
            &format!("/api/devices/{id}/flash?manual_boot=true"),
            json!({})
        )
        .await?
        .0,
        200
    );
    assert!(app.state().queue[0].manual_boot);
    assert_eq!(upload(&app, &[("x.zip", b"invalid")]).await?.0, 409);
    assert_eq!(
        post(&app, "/api/package/load", json!({"path":outside}))
            .await?
            .0,
        409
    );
    let handle = DesktopHandle(app.clone());
    assert!(!handle.prepare_close().await);
    assert!(app.state().cancel(&id));
    assert!(handle.prepare_close().await);
    assert_eq!(post(&app, "/api/watcher/start", json!({})).await?.0, 503);
    Ok(())
}

#[test]
fn queue_keeps_its_selected_settings_limits_parallelism_and_handles_cancellation() -> Result<()> {
    let (_dir, app) = fixture()?;
    let mut state = app.state();
    select_fixture(&mut state)?;
    state.settings.auto_flash = true;
    state.settings.max_parallel = 1;
    state.settings.baud_override = Some(57600);
    let mut unsupported = port("not-an-esp");
    unsupported.usb.vid = 1;
    state.reconcile(vec![port("A"), port("B"), unsupported]);
    assert_eq!(state.queue.len(), 2);
    state.settings.baud_override = Some(115200);
    let first = state.next_job().unwrap();
    assert_eq!(first.package.baud_rate, 57600);
    assert!(state.next_job().is_none());
    assert!(state.enqueue(&first.id, true, false).is_err());
    let second = state.queue[0].id.clone();
    assert!(state.cancel(&second));
    assert!(state.cancel(&first.id));
    assert!(first.cancel.load(Ordering::Acquire));
    assert!(state.busy());
    state.finish(&first, Duration::ZERO, Err(anyhow::anyhow!("cancelled")));
    assert_eq!(state.history[0].status, "Cancelled");
    assert!(!state.busy());
    assert!(state.next_job().is_none());
    state.reconcile(vec![port("A"), port("B")]);
    assert!(state.queue.is_empty());
    state.clear_devices("clear-all");
    assert!(state.devices.is_empty());
    assert!(!state.settings.auto_flash);
    Ok(())
}

#[test]
fn factory_queue_refills_and_accepts_a_new_board_on_a_reused_port() -> Result<()> {
    let (_dir, app) = fixture()?;
    let mut state = app.state();
    select_fixture(&mut state)?;
    state.settings.max_parallel = 2;
    state.settings.auto_flash = true;
    let batch = || vec![port("A"), port("B"), port("C"), port("D")];
    state.reconcile(batch());
    assert_eq!(state.queue.len(), 4);
    let first = state.next_job().unwrap();
    let second = state.next_job().unwrap();
    assert!(state.next_job().is_none());
    state.on_progress(&first, identity());
    state.finish(&first, Duration::from_secs(1), Ok(()));
    let third = state.next_job().unwrap();
    assert_eq!(state.active_count(), 2);
    assert_eq!(state.queue.len(), 1);

    // After an observed disconnect the next board can have the same USB bridge ID.
    let path = state.devices[&first.id].port.path.clone();
    state.reconcile(batch().into_iter().filter(|p| p.path != path).collect());
    state.reconcile(batch());
    assert_eq!(state.queue.len(), 2);
    assert!(!state.devices.contains_key(&first.id));
    assert!(state.next_job().is_none());
    state.finish(&second, Duration::from_secs(1), Ok(()));
    state.finish(&third, Duration::from_secs(1), Ok(()));
    let fourth = state.next_job().unwrap();
    let replacement = state.next_job().unwrap();
    assert_eq!(state.devices[&replacement.id].port.path, path);
    state.on_progress(
        &replacement,
        FlashEvent::Identity {
            chip: "esp32".into(),
            mac: "02:00:00:00:00:05".into(),
        },
    );
    assert!(!replacement.skip.load(Ordering::Acquire));
    state.finish(&fourth, Duration::from_secs(1), Ok(()));
    state.finish(&replacement, Duration::from_secs(1), Ok(()));
    state.reconcile(batch());
    assert!(!state.busy());
    assert_eq!(state.history.len(), 5);
    assert_eq!(state.history[0].mac.as_deref(), Some("02:00:00:00:00:05"));
    Ok(())
}

fn identity() -> FlashEvent {
    FlashEvent::Identity {
        chip: "esp32".into(),
        mac: "12:34:56:78:90:AB".into(),
    }
}

#[tokio::test]
async fn completed_mac_suppresses_auto_duplicates_history_expires_from_disk() -> Result<()> {
    let (dir, app) = fixture()?;
    {
        let mut state = app.state();
        select_fixture(&mut state)?;
        state.settings.auto_flash = true;
        state.reconcile(vec![port("A")]);
        let job = state.next_job().unwrap();
        state.on_progress(&job, identity());
        state.finish(&job, Duration::from_millis(20), Ok(()));
        assert_eq!(state.clear_devices("clear-completed"), 1);
        state.reconcile(vec![port("A")]);
        assert!(state.queue.is_empty());
        state.reconcile(Vec::new());
        state.reconcile(vec![port("B")]);
        let duplicate = state.next_job().unwrap();
        state.on_progress(&duplicate, identity());
        assert!(duplicate.skip.load(Ordering::Acquire));
        assert!(duplicate.cancel.load(Ordering::Acquire));
        state.finish(&duplicate, Duration::ZERO, Ok(()));
        assert_eq!(state.history.len(), 1);
        state.enqueue(&duplicate.id, true, false)?;
        let forced = state.next_job().unwrap();
        state.on_progress(&forced, identity());
        assert!(!forced.cancel.load(Ordering::Acquire));
        state.finish(
            &forced,
            Duration::ZERO,
            Err(anyhow::anyhow!("verify failed")),
        );
    }
    let (code, response) = send(
        &app,
        Request::get("/api/history")
            .header("host", HOST)
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(code, 200);
    assert_eq!(response["history"][0]["status"], "Failed");
    assert_eq!(response["history"][1]["status"], "Completed");
    assert_eq!(response["history"][1]["mac"], "12:34:56:78:90:AB");
    assert_eq!(response["history"][1]["version"], "1.2");
    assert_eq!(response["history"][1]["duration_ms"], 20);
    let mut restored = State::load(dir.path().to_owned())?;
    assert_eq!(restored.history.len(), 2);
    restored.history[1].timestamp -= TimeDelta::days(1);
    restored.persist_history();
    assert_eq!(State::load(dir.path().to_owned())?.history.len(), 1);
    let persisted: Value = serde_json::from_slice(&fs::read(dir.path().join("history.json"))?)?;
    assert_eq!(persisted.as_array().unwrap().len(), 1);
    let (status, _) = send(
        &app,
        Request::delete("/api/history")
            .header("host", HOST)
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(status, 200);
    assert!(State::load(dir.path().to_owned())?.history.is_empty());
    Ok(())
}

#[test]
fn replacement_cannot_inherit_a_stale_flash_request() -> Result<()> {
    let (_temp, app) = fixture()?;
    let mut state = app.state();
    select_fixture(&mut state)?;
    state.reconcile(vec![port("USB1")]);
    let old = state.devices.keys().next().unwrap().clone();
    state.enqueue(&old, true, false)?;
    let mut replacement = port("USB1");
    replacement.usb.serial_number = Some("new-board".into());
    state.reconcile(vec![replacement]);
    assert!(!state.busy());
    assert!(state.enqueue(&old, true, false).is_err());
    assert_eq!(state.devices.len(), 1);
    assert!(state.next_job().is_none());
    Ok(())
}

#[test]
fn native_usb_reenumeration_and_erase_overrides_are_guarded() -> Result<()> {
    let (_temp, app) = fixture()?;
    let mut state = app.state();
    select_fixture(&mut state)?;
    let mut board = port("before");
    board.usb.vid = 0x303a;
    board.usb.pid = 0x1001;
    state.reconcile(vec![board.clone()]);
    let id = state.devices.keys().next().unwrap().clone();
    state.package.as_mut().unwrap().application_only = true;
    state.settings.erase_all_override = Some(true);
    assert!(state.enqueue(&id, true, false).is_err());
    state.settings.erase_all_override = None;
    state.settings.auto_flash = true;
    state.enqueue(&id, false, false)?;
    let job = state.next_job().unwrap();
    board.path = "after".into();
    state.reconcile(vec![board]);
    assert_eq!(state.devices.len(), 1);
    assert!(state.queue.is_empty());
    assert!(!job.cancel.load(Ordering::Acquire));
    Ok(())
}

#[test]
fn expiry_notifies_idle_websocket_subscribers() -> Result<()> {
    let (_temp, app) = fixture()?;
    let mut state = app.state();
    select_fixture(&mut state)?;
    state.reconcile(vec![port("USB1")]);
    let id = state.devices.keys().next().unwrap().clone();
    state.enqueue(&id, true, false)?;
    let job = state.next_job().unwrap();
    state.finish(&job, Duration::ZERO, Err(anyhow::anyhow!("board absent")));
    let updates = state.changed.subscribe();
    state.prune_history();
    assert!(!updates.has_changed()?);
    state.history[0].timestamp -= TimeDelta::days(1);
    state.prune_history();
    assert!(updates.has_changed()?);
    assert_eq!(state.snapshot()["history"], json!([]));
    Ok(())
}

#[tokio::test]
async fn standalone_build_includes_its_default_icon() -> Result<()> {
    let (_dir, app) = fixture()?;
    assert!(app.state().branding.logo.is_none());
    assert!(app.state().branding.favicon.is_none());
    let response = api::router(app, HOST.parse()?)
        .oneshot(
            Request::get("/favicon.ico")
                .header("host", HOST)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "image/x-icon");
    assert_eq!(
        &to_bytes(response.into_body(), 1024 * 1024).await?[..],
        &include_bytes!("../../favicon.ico")[..]
    );
    Ok(())
}
