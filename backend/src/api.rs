use crate::{
    config::{self, Branding},
    coordinator::App,
    firmware, package_import, platformio_package,
    state::label,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{
        DefaultBodyLimit, Multipart, Path, Query, Request, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    path::{Path as FsPath, PathBuf},
    sync::atomic::Ordering,
    time::Duration,
};
use tokio::{sync::OwnedMutexGuard, task, time};

#[derive(RustEmbed)]
#[folder = "../devicebreeder/static/dist"]
struct Assets;

#[derive(Debug)]
struct ApiError(StatusCode, String);
type Reply = Result<Json<Value>, ApiError>;

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"ok":false,"detail":self.1}))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        Self(StatusCode::BAD_REQUEST, format!("{error:#}"))
    }
}

fn missing() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "Not found".into())
}

fn action(detail: impl Into<String>) -> Reply {
    Ok(Json(json!({"ok":true,"detail":detail.into()})))
}

pub fn router(app: App, addr: SocketAddr) -> Router {
    Router::new()
        .route("/", get(|| async { asset("index.html") }))
        .route(
            "/static/{*path}",
            get(|Path(path): Path<String>| async move { asset(&path) }),
        )
        .route("/api/branding/{asset}", get(brand))
        .route(
            "/favicon.ico",
            get(|app: State<App>| brand(app, Path("favicon".into()))),
        )
        .route("/ws", get(ws))
        .route(
            "/api/state",
            get(|State(app): State<App>| async move { Json(app.state().snapshot()) }),
        )
        .route("/api/history", get(history).delete(clear_history))
        .route(
            "/api/packages",
            get(|State(app): State<App>| async move {
                Json(json!({"ok":true,"packages":app.state().catalog}))
            }),
        )
        .route(
            "/api/packages/import",
            post(import).layer(DefaultBodyLimit::max(258 * 1024 * 1024)),
        )
        .route("/api/packages/validate", post(validate))
        .route("/api/packages/scan", post(scan))
        .route("/api/packages/delete", post(delete))
        .route("/api/packages/create-platformio", post(create))
        .route("/api/package/load", post(select))
        .route("/api/package/select", post(select))
        .route("/api/settings", post(settings))
        .route("/api/devices/{action}", post(devices))
        .route("/api/devices/{id}/{*action}", post(device))
        .route("/api/watcher/{action}", post(watcher))
        .fallback(|| async { missing() })
        .layer(middleware::from_fn_with_state(addr, local_only))
        .with_state(app)
}

// Protect both the HTTP API and WebSocket upgrade. A loopback bind alone
// doesn't prevent requests from another browser origin or DNS rebinding.
async fn local_only(State(addr): State<SocketAddr>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();
    let same_host = host == addr.to_string()
        || host == format!("localhost:{}", addr.port())
        || (addr.port() == 80 && (host == "localhost" || host == addr.ip().to_string()));
    let trusted_origin = headers
        .get_all(header::ORIGIN)
        .iter()
        .all(|o| *o == format!("http://{host}"));
    let same_site = headers
        .get_all("sec-fetch-site")
        .iter()
        .all(|s| s == "same-origin" || s == "none");
    if !same_host || !trusted_origin || !same_site {
        return ApiError(
            StatusCode::FORBIDDEN,
            "Use the local DeviceBreeder dashboard".into(),
        )
        .into_response();
    }
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    headers.insert(header::X_FRAME_OPTIONS, "DENY".parse().unwrap());
    headers.insert(
        "cross-origin-resource-policy",
        "same-origin".parse().unwrap(),
    );
    response
}

fn asset(path: &str) -> Response {
    match Assets::get(path) {
        Some(file) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            ([(header::CONTENT_TYPE, mime.as_ref())], file.data).into_response()
        }
        None => missing().into_response(),
    }
}

async fn brand(State(app): State<App>, Path(asset): Path<String>) -> Result<Response, ApiError> {
    let path = match &*asset {
        "logo" => app.state().branding.logo.clone(),
        "favicon" => app.state().branding.favicon.clone(),
        _ => None,
    };
    // Finder and extracted standalone builds have no repository working directory.
    if asset == "favicon" && path.is_none() {
        let icon = include_bytes!("../../favicon.ico");
        return Ok(([(header::CONTENT_TYPE, "image/x-icon")], &icon[..]).into_response());
    }
    let path = path.ok_or_else(missing)?;
    let mime = mime_guess::from_path(&path).first_or_octet_stream();
    let data = task::spawn_blocking(move || firmware::read_limited(&path, 8 * 1024 * 1024))
        .await
        .context("Asset read failed")??;
    Ok((
        [
            (header::CONTENT_TYPE, mime.as_ref()),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox",
            ),
        ],
        data,
    )
        .into_response())
}

async fn ws(State(app): State<App>, upgrade: WebSocketUpgrade) -> Response {
    upgrade
        .max_message_size(4096)
        .on_upgrade(move |socket| stream(socket, app))
}

async fn stream(mut socket: WebSocket, app: App) {
    let mut changed = app.state().changed.subscribe();
    changed.mark_changed();
    let mut heartbeat = time::interval(Duration::from_secs(15));
    heartbeat.tick().await;
    loop {
        let payload = tokio::select! {
            _ = changed.changed() => {
                if app.closing.load(Ordering::Acquire) {break;}
                let state = app.state();
                changed.borrow_and_update();
                json!({"type":"snapshot","data":state.snapshot()})
            },
            _ = heartbeat.tick() => json!({"type":"heartbeat"}),
            event = socket.recv() => match event {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                _ => continue,
            },
        };
        let message = Message::Text(payload.to_string().into());
        if !matches!(
            time::timeout(Duration::from_secs(10), socket.send(message)).await,
            Ok(Ok(()))
        ) {
            break;
        }
        // Coalesce fast progress and serial events. Slow clients get a current
        // snapshot, never an unbounded backlog or a partial update.
        time::sleep(Duration::from_millis(100)).await;
    }
}

async fn history(State(app): State<App>) -> Reply {
    let mut state = app.state();
    state.prune_history();
    Ok(Json(json!({"ok":true,"history":state.history})))
}

async fn clear_history(State(app): State<App>) -> Reply {
    let mut state = app.state();
    config::save_json(&state.dir, "history.json", &json!([]))?;
    state.history.clear();
    state.notify();
    action("Flash history cleared")
}

fn gate(app: &App) -> Result<OwnedMutexGuard<()>, ApiError> {
    let guard = app.operations.clone().try_lock_owned().map_err(|_| {
        ApiError(
            StatusCode::CONFLICT,
            "Another firmware operation is in progress".into(),
        )
    })?;
    if app.closing.load(Ordering::Acquire) {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "DeviceBreeder is closing".into(),
        ));
    }
    Ok(guard)
}

fn changing(app: &App) -> Result<OwnedMutexGuard<()>, ApiError> {
    let guard = gate(app)?;
    let mut state = app.state();
    if state.busy() {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Wait for queued and active flashes to finish before changing firmware.".into(),
        ));
    }
    state.disarm();
    Ok(guard)
}

// The operation guard moves to the worker. A disconnected browser must not
// release it mid-import and permit a conflicting flash or library change.
async fn blocking(
    app: App,
    guard: OwnedMutexGuard<()>,
    work: impl FnOnce(&App, &FsPath) -> Result<Value> + Send + 'static,
) -> Reply {
    task::spawn_blocking(move || {
        let _guard = guard;
        let dir = app.state().settings.package_scan_dir.clone();
        let result = work(&app, &dir);
        if let Err(err) = &result {
            app.state().activity("firmware", "error", err.to_string());
        }
        result.map(Json).map_err(ApiError::from)
    })
    .await
    .context("Firmware worker failed")?
}

fn rescan(app: &App, dir: &FsPath) {
    let scan = firmware::scan(dir);
    let mut state = app.state();
    match scan {
        Ok(entries) => {
            state.catalog = entries;
            state.notify();
        }
        Err(error) => {
            state.catalog.clear();
            state.activity("package_scan", "error", error.to_string());
        }
    }
}

async fn import(State(app): State<App>, mut upload: Multipart) -> Reply {
    let guard = changing(&app)?;
    let mut files = Vec::new();
    let mut size = 0;
    while let Some(file) = upload
        .next_field()
        .await
        .context("Invalid multipart upload")?
    {
        if file.name() != Some("files") || files.len() >= 4096 {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "Upload up to 4096 files in the files field".into(),
            ));
        }
        let name = file
            .file_name()
            .context("Missing upload filename")?
            .to_owned();
        let bytes = file
            .bytes()
            .await
            .context("Upload too large or incomplete")?;
        size += bytes.len();
        if size > 256 * 1024 * 1024 {
            return Err(ApiError(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Upload must be at most 256 MiB".into(),
            ));
        }
        files.push((name, bytes.to_vec()));
    }
    blocking(app, guard, move |app, dir| {
        let (package, created) = package_import::import(files, dir)?;
        let info = package.to_dict();
        let status = if created {
            "Imported and selected"
        } else {
            "Selected existing package"
        };
        let detail = format!("{status} — {}", label(&package));
        app.state().select(package)?;
        rescan(app, dir);
        Ok(json!({"ok":true,"created":created,"package":info,"detail":detail}))
    })
    .await
}

#[derive(Deserialize)]
struct Manifest {
    path: PathBuf,
}

async fn select(State(app): State<App>, Json(body): Json<Manifest>) -> Reply {
    let guard = changing(&app)?;
    blocking(app, guard, move |app, dir| {
        let path = firmware::library_path(dir, &config::expand(&body.path))?;
        let package = firmware::load(&path)?;
        let info = package.to_dict();
        app.state().select(package)?;
        rescan(app, dir);
        Ok(json!({"ok":true,"package":info}))
    })
    .await
}

async fn validate(State(app): State<App>, Json(body): Json<Manifest>) -> Reply {
    let guard = gate(&app)?;
    blocking(app, guard, move |app, dir| {
        let path = firmware::library_path(dir, &config::expand(&body.path))?;
        let result = firmware::validate(&path);
        let level = if result["ok"] == true {
            "info"
        } else {
            "warning"
        };
        app.state().activity(
            "package_validate",
            level,
            format!("Validated {}", path.display()),
        );
        Ok(json!({"ok":result["ok"],"validation":result}))
    })
    .await
}

async fn delete(State(app): State<App>, Json(body): Json<Manifest>) -> Reply {
    let guard = changing(&app)?;
    blocking(app,guard,move |app,dir| {
        let path = firmware::library_path(dir,&config::expand(&body.path))?;
        ensure!(app.state().catalog.iter().any(|p|p["manifest_path"]==path.to_string_lossy().as_ref()),"Firmware is not in the current library");
        let recovery = firmware::remove(dir,&path)?;
        {
            let mut state = app.state();
            if state.settings.last_package_path.as_ref()==Some(&path) ||
                state.package.as_ref().is_some_and(|p| p.manifest_path==path) {
                state.set_package(None);
                state.settings.save(&state.dir)?;
            }
            state.activity("package_delete","info",format!("Archived {}",path.display()));
        }
        rescan(app,dir);
        Ok(json!({"ok":true,"detail":format!("Firmware removed. Recovery files: {}",recovery.display()),"recovery_path":recovery}))
    }).await
}

async fn create(State(app): State<App>, Json(body): Json<Value>) -> Reply {
    let guard = changing(&app)?;
    blocking(app, guard, move |app, dir| {
        let result = platformio_package::create(&body, dir)?;
        rescan(app, dir);
        app.state().activity(
            "package_create",
            "info",
            format!("Created {}", result["manifest_path"]),
        );
        Ok(result)
    })
    .await
}

#[derive(Deserialize)]
struct Scan {
    scan_dir: Option<PathBuf>,
}

async fn scan(State(app): State<App>, Json(body): Json<Scan>) -> Reply {
    let guard = gate(&app)?;
    blocking(app, guard, move |app, dir| {
        let target = match body.scan_dir.filter(|p| !p.as_os_str().is_empty()) {
            Some(path) => config::library_dir(&path)?,
            None => dir.to_owned(),
        };
        if target != dir {
            update_settings(app, json!({"package_scan_dir":target}))?;
        } else {
            rescan(app, dir);
        }
        let mut state = app.state();
        let count = state.catalog.len();
        state.activity("package_scan", "info", format!("Found {count} package(s)"));
        Ok(json!({"ok":true,"packages":state.catalog}))
    })
    .await
}

fn update_settings(app: &App, body: Value) -> Result<Value> {
    ensure!(
        body.get("last_package_path").is_none(),
        "Select packages from the firmware library"
    );
    let mut next = app.state().settings.merge(body)?;
    next.package_scan_dir = config::library_dir(&next.package_scan_dir)?;
    let changed = next.package_scan_dir != app.state().settings.package_scan_dir;
    if changed {
        next.last_package_path = None;
        next.erase_all_override = None;
        next.auto_flash = false;
    }
    let branding = Branding::resolve(&next);
    {
        let mut state = app.state();
        if changed {
            ensure!(!state.busy(), "Cannot change library during a flash");
        }
        if next.auto_flash {
            ensure!(
                state.watcher,
                "Start the USB watcher before enabling auto flash"
            );
            ensure!(
                state.package.as_ref().is_some_and(|p| p.chip.is_some()),
                "Select a package with a known chip before enabling auto flash"
            );
        }
        ensure!(
            next.erase_all_override != Some(true)
                || !state.package.as_ref().is_some_and(|p| p.application_only),
            "An application-only package cannot erase the whole device"
        );
        next.save(&state.dir)?;
        if changed {
            state.set_package(None);
        }
        state.settings = next.clone();
        state.branding = branding;
        state.notify();
    }
    if changed {
        rescan(app, &next.package_scan_dir);
    }
    Ok(json!({"ok":true,"settings":next}))
}

async fn settings(State(app): State<App>, Json(body): Json<Value>) -> Reply {
    let guard = gate(&app)?;
    blocking(app, guard, move |app, _| update_settings(app, body)).await
}

async fn watcher(State(app): State<App>, Path(command): Path<String>) -> Reply {
    match command.as_str() {
        "start" => {
            let _guard = gate(&app)?;
            {
                let mut state = app.state();
                state.watcher = true;
                state.activity("watcher", "info", "USB watcher started");
            }
            app.discover(false).await?;
            action("Watcher started")
        }
        "stop" => {
            app.state().stop_watcher();
            action("Watcher stopped")
        }
        _ => Err(missing()),
    }
}

async fn devices(State(app): State<App>, Path(command): Path<String>) -> Reply {
    match command.as_str() {
        "refresh" => {
            app.discover(true).await?;
            action("USB scan refreshed")
        }
        "flash-all" | "retry-failed" => {
            let _guard = gate(&app)?;
            let mut state = app.state();
            let retry = command == "retry-failed";
            let targets: Vec<_> = state
                .devices
                .iter()
                .filter(|(_, d)| !retry || d.status == "failed")
                .map(|(id, _)| id.clone())
                .collect();
            let count = targets
                .iter()
                .filter(|id| state.enqueue(id, retry, false).is_ok())
                .count();
            action(format!("Queued {count} device(s)"))
        }
        "clear-completed" | "remove-disconnected" | "clear-all" => {
            let count = app.state().clear_devices(&command);
            action(format!("Cleared {count} device(s)"))
        }
        _ => Err(missing()),
    }
}

#[derive(Default, Deserialize)]
struct FlashQuery {
    #[serde(default)]
    manual_boot: bool,
}

async fn device(
    State(app): State<App>,
    Path((id, command)): Path<(String, String)>,
    Query(query): Query<FlashQuery>,
    bytes: Bytes,
) -> Reply {
    let _guard = if matches!(command.as_str(), "flash" | "monitor/open") {
        Some(gate(&app)?)
    } else {
        None
    };
    let mut state = app.state();
    let default_baud = state.settings.default_monitor_baud;
    let d = state.devices.get_mut(&id).ok_or_else(missing)?;
    let detail = match command.as_str() {
        "flash" => {
            state.enqueue(&id, true, query.manual_boot)?;
            "Device queued for flashing"
        }
        "stop" => {
            if !state.cancel(&id) {
                return Err(ApiError(StatusCode::CONFLICT, "No active flash job".into()));
            }
            "Cancellation requested"
        }
        "logs/clear" => {
            d.logs.clear();
            "Device log cleared"
        }
        "monitor/open" => {
            #[derive(Deserialize)]
            struct Open {
                baud_rate: Option<u32>,
            }
            let baud = if bytes.is_empty() {
                default_baud
            } else {
                serde_json::from_slice::<Open>(&bytes)
                    .context("Invalid baud rate")?
                    .baud_rate
                    .unwrap_or(default_baud)
            };
            d.open_monitor(baud)?;
            "Opening serial monitor"
        }
        "monitor/close" => {
            d.close_monitor();
            "Closing serial monitor"
        }
        "monitor/clear" => {
            d.monitor_logs.clear();
            "Monitor buffer cleared"
        }
        "monitor/send" => {
            #[derive(Deserialize)]
            struct Send {
                text: String,
            }
            let input: Send = serde_json::from_slice(&bytes).context("Expected serial text")?;
            d.send_serial(input.text)?;
            "Serial line sent"
        }
        _ => return Err(missing()),
    };
    state.notify();
    action(detail)
}
