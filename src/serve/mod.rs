use anyhow::Result;
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime};
use tower_http::trace::TraceLayer;

use crate::serve::project::ProjectSettings;

#[derive(Serialize)]
pub struct HealthResponse {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

pub mod api;
pub mod assets;
pub mod bench_job;
pub mod eval_api;
pub mod jobs;
pub mod lsp_api;
pub mod project;
pub mod reports;

pub struct PlayState {
    pub collections_dir: PathBuf,
    pub collections_dirs: Vec<PathBuf>,
    pub shares_dir: PathBuf,
    pub project_root: Option<PathBuf>,
    pub project_settings: Option<ProjectSettings>,
    pub history_lock: tokio::sync::Mutex<()>,
    pub write_lock: tokio::sync::Mutex<()>,
    pub collections_mtime: Arc<AtomicU64>,
    pub jobs: Arc<jobs::JobRegistry>,
    pub watcher_state: Arc<WatcherState>,
}

#[derive(Default)]
pub struct WatcherState {
    available: std::sync::atomic::AtomicBool,
    reconcile_next_event: std::sync::atomic::AtomicBool,
    snapshot: std::sync::Mutex<Option<FileSnapshot>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareState {
    pub id: String,
    pub endpoint: String,
    pub headers: std::collections::HashMap<String, String>,
    pub bodies: Vec<String>,
    pub address: Option<String>,
    pub protocol: Option<String>,
    pub tls: Option<bool>,
    pub tls_insecure: Option<bool>,
    pub created_at: i64,
    pub expires_at: i64,
    pub access_count: u64,
    #[serde(default)]
    pub redacted: Vec<String>,
}

async fn static_handler(Path(path): Path<String>) -> Response {
    assets::handle_embedded(&format!("assets/{}", path)).await
}

async fn index_handler() -> Response {
    assets::handle_embedded("").await
}

async fn spa_fallback(Path(path): Path<String>) -> Response {
    if path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    }
    if !path.is_empty()
        && let Some(resp) = assets::try_get_asset(&path)
    {
        return resp;
    }
    assets::handle_embedded("").await
}

#[derive(Serialize)]
pub struct VersionResponse {
    pub version: String,
}

pub async fn version_handler() -> Json<VersionResponse> {
    Json(VersionResponse {
        version: env!("CARGO_PKG_VERSION").to_string(),
    })
}

async fn health_handler() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".into(),
        build: assets::build_id(),
    })
}

#[derive(Serialize, Default)]
pub struct ServerEnv {
    pub address: Option<String>,
    pub tls_ca: Option<String>,
    pub tls_cert: Option<String>,
    pub tls_key: Option<String>,
    pub tls_server_name: Option<String>,
    pub compression: Option<String>,
}

fn server_env() -> ServerEnv {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    ServerEnv {
        address: var(crate::config::ENV_GRPCTESTIFY_ADDRESS),
        tls_ca: var("GRPCTESTIFY_TLS_CA_FILE"),
        tls_cert: var("GRPCTESTIFY_TLS_CERT_FILE"),
        tls_key: var("GRPCTESTIFY_TLS_KEY_FILE"),
        tls_server_name: var("GRPCTESTIFY_TLS_SERVER_NAME"),
        compression: var("GRPCTESTIFY_COMPRESSION"),
    }
}

#[derive(Serialize)]
pub struct InfoResponse {
    pub version: String,
    pub status: String,
    pub project: Option<api::ProjectInfo>,
    pub env: ServerEnv,
    pub collections_mtime: u64,
    pub workspace: String,
    pub root: String,
    pub shares_path: String,
}

pub async fn info_handler(State(state): State<Arc<PlayState>>) -> Json<InfoResponse> {
    if !state
        .watcher_state
        .available
        .load(std::sync::atomic::Ordering::Acquire)
    {
        let roots = watch_roots(&state.collections_dirs, state.project_root.as_deref());
        if let Err(error) = refresh_fallback_snapshot(
            &roots,
            &state.watcher_state.snapshot,
            &state.collections_mtime,
        ) {
            tracing::debug!("Playground file fallback scan failed: {error}.");
        }
    }
    let project = if state.project_root.is_some() {
        Some(api::project_info_inner(&state))
    } else {
        None
    };
    let dir = api::primary_dir(&state);
    Json(InfoResponse {
        version: env!("CARGO_PKG_VERSION").to_string(),
        status: "ok".into(),
        project,
        env: server_env(),
        collections_mtime: state.collections_mtime.load(Ordering::Relaxed),
        workspace: dir
            .canonicalize()
            .unwrap_or_else(|_| dir.to_path_buf())
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| dir.to_string_lossy().to_string()),
        root: workspace_identity(dir),
        shares_path: if state.project_root.is_some() {
            ".grpctestify/shares".to_string()
        } else {
            "shares".to_string()
        },
    })
}

fn workspace_identity(dir: &std::path::Path) -> String {
    use sha2::Digest;
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let digest = sha2::Sha256::digest(canonical.to_string_lossy().as_bytes());
    let short: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    let name = canonical
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| dir.to_string_lossy().to_string());
    format!("{name}#{short}")
}

pub(super) fn redact_query(query: &str) -> String {
    query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((key, _)) if key == "token" => format!("{key}=<redacted>"),
            _ => pair.to_string(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn use_color() -> bool {
    std::env::var_os("NO_COLOR").is_none()
}

macro_rules! ansi {
    ($code:expr) => {{ if use_color() { $code } else { "" } }};
}

const ANSI_GREEN: &str = "\x1b[32m";
const ANSI_YELLOW: &str = "\x1b[33m";
const ANSI_RED: &str = "\x1b[31m";
const ANSI_CYAN: &str = "\x1b[36m";
const ANSI_BOLD: &str = "\x1b[1m";
const ANSI_RESET: &str = "\x1b[0m";

fn status_color(code: u16) -> &'static str {
    if !use_color() {
        return "";
    }
    if code < 300 {
        ANSI_GREEN
    } else if code < 400 {
        ANSI_CYAN
    } else if code < 500 {
        ANSI_YELLOW
    } else {
        ANSI_RED
    }
}

fn fmt_size(bytes: &str) -> String {
    if let Ok(b) = bytes.parse::<f64>() {
        if b >= 1_000_000.0 {
            format!("{:.1}MB", b / 1_000_000.0)
        } else if b >= 1_000.0 {
            format!("{:.1}KB", b / 1_000.0)
        } else {
            format!("{}B", b as u64)
        }
    } else {
        bytes.to_string()
    }
}

async fn access_log_middleware(
    req: axum::http::Request<Body>,
    next: axum::middleware::Next,
) -> Response {
    let path = req.uri().path().to_string();
    if path == "/api/health" {
        return next.run(req).await;
    }

    let method = req.method().clone();
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{}", redact_query(q)))
        .unwrap_or_default();
    let start = Instant::now();
    let response = next.run(req).await;

    let status = response.status().as_u16();
    let duration_s = start.elapsed().as_secs_f64();
    let duration = if duration_s >= 1.0 {
        format!("{:.2}s", duration_s)
    } else {
        format!("{:.1}ms", duration_s * 1000.0)
    };
    let size = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .map(fmt_size)
        .unwrap_or_else(|| "-".into());

    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    let now = format!(
        "{:02}:{:02}:{:02}.{:03}",
        now.hour(),
        now.minute(),
        now.second(),
        now.millisecond()
    );
    let full_path = format!("{}{}", path, query);

    if path.starts_with("/api/") {
        let status_fmt = format!(
            "{bold}{color}{status}{reset}",
            bold = ansi!(ANSI_BOLD),
            color = status_color(status),
            status = status,
            reset = ansi!(ANSI_RESET)
        );
        println!(
            "{} {} {:>7} {:>7} {} {}",
            now, status_fmt, duration, size, method, full_path
        );
    } else if status >= 400 {
        println!("{} {} {} {}", now, status, method, full_path);
    }

    response
}

type FileSnapshot = HashMap<PathBuf, (SystemTime, u64)>;

impl WatcherState {
    fn for_roots(roots: &[PathBuf]) -> Self {
        Self {
            available: std::sync::atomic::AtomicBool::new(false),
            reconcile_next_event: std::sync::atomic::AtomicBool::new(false),
            snapshot: std::sync::Mutex::new(collect_watched_files(roots).ok()),
        }
    }
}

fn watch_roots(dirs: &[PathBuf], project_root: Option<&std::path::Path>) -> Vec<PathBuf> {
    let mut roots = dirs.to_vec();
    if let Some(root) = project_root {
        roots.push(root.to_path_buf());
    }
    roots
}

fn collect_watched_files(roots: &[PathBuf]) -> io::Result<FileSnapshot> {
    let mut files = HashMap::new();
    for root in roots {
        match std::fs::metadata(root) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }

        for entry in walkdir::WalkDir::new(root).follow_links(false) {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error)
                    if error
                        .io_error()
                        .is_some_and(|error| error.kind() == io::ErrorKind::NotFound) =>
                {
                    continue;
                }
                Err(error) => return Err(io::Error::other(error)),
            };
            if !entry.file_type().is_file() {
                continue;
            }

            let name = entry.file_name().to_string_lossy();
            if !name.ends_with(".gctf") && !name.starts_with(".env.") && name != "settings.json" {
                continue;
            }

            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error)
                    if error
                        .io_error()
                        .is_some_and(|error| error.kind() == io::ErrorKind::NotFound) =>
                {
                    continue;
                }
                Err(error) => return Err(io::Error::other(error)),
            };
            files.insert(entry.into_path(), (metadata.modified()?, metadata.len()));
        }
    }
    Ok(files)
}

fn refresh_fallback_snapshot(
    roots: &[PathBuf],
    snapshot: &std::sync::Mutex<Option<FileSnapshot>>,
    mtime: &AtomicU64,
) -> io::Result<bool> {
    let current = collect_watched_files(roots)?;
    let mut snapshot = snapshot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(previous) = snapshot.as_ref() else {
        *snapshot = Some(current);
        return Ok(false);
    };
    if previous == &current {
        return Ok(false);
    }
    *snapshot = Some(current);
    mtime.fetch_add(1, Ordering::Relaxed);
    Ok(true)
}

fn mark_watcher_available(
    watcher_state: &WatcherState,
    roots: &[PathBuf],
    mtime: &AtomicU64,
) -> io::Result<()> {
    refresh_fallback_snapshot(roots, &watcher_state.snapshot, mtime)?;
    watcher_state
        .reconcile_next_event
        .store(true, std::sync::atomic::Ordering::Release);
    watcher_state
        .available
        .store(true, std::sync::atomic::Ordering::Release);
    Ok(())
}

fn replace_fallback_snapshot(
    roots: &[PathBuf],
    snapshot: &std::sync::Mutex<Option<FileSnapshot>>,
) -> io::Result<()> {
    let current = collect_watched_files(roots)?;
    *snapshot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(current);
    Ok(())
}

const WATCHER_BATCH_WINDOW: std::time::Duration = std::time::Duration::from_millis(100);

fn collect_watcher_batch(
    rx: &std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
    first: notify::Result<notify::Event>,
    max_wait: std::time::Duration,
) -> Vec<notify::Result<notify::Event>> {
    let deadline = std::time::Instant::now() + max_wait;
    let mut batch = vec![first];
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            return batch;
        }
        match rx.recv_timeout(deadline.duration_since(now)) {
            Ok(event) => batch.push(event),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return batch,
        }
    }
}

fn apply_watcher_batch(
    events: &[notify::Result<notify::Event>],
    mtime: &AtomicU64,
    watcher_state: &WatcherState,
    skip_invalidation: bool,
) -> bool {
    let mut has_valid_event = false;
    let mut has_removal = false;
    for event in events.iter().filter_map(|event| event.as_ref().ok()) {
        has_valid_event = true;
        has_removal |= matches!(event.kind, notify::EventKind::Remove(_));
    }
    if has_valid_event
        && !has_removal
        && !skip_invalidation
        && watcher_state.available.load(Ordering::Acquire)
    {
        mtime.fetch_add(1, Ordering::Relaxed);
    }
    has_removal
}

fn reconcile_watcher_batch(
    events: &[notify::Result<notify::Event>],
    roots: &[PathBuf],
    mtime: &AtomicU64,
    watcher_state: &WatcherState,
) -> io::Result<bool> {
    let skip_invalidation = watcher_state
        .reconcile_next_event
        .swap(false, std::sync::atomic::Ordering::AcqRel);
    if skip_invalidation {
        refresh_fallback_snapshot(roots, &watcher_state.snapshot, mtime)?;
    }
    Ok(apply_watcher_batch(
        events,
        mtime,
        watcher_state,
        skip_invalidation,
    ))
}

fn register_watch_roots(watcher: &mut notify::RecommendedWatcher, roots: &[PathBuf]) -> bool {
    use notify::{RecursiveMode, Watcher};

    let mut all_registered = !roots.is_empty();
    for root in roots {
        if !root.is_dir() {
            all_registered = false;
            continue;
        }
        if let Err(error) = watcher.watch(root, RecursiveMode::Recursive) {
            tracing::warn!("Cannot watch {}: {}.", root.display(), error);
            all_registered = false;
        }
    }
    all_registered
}

fn receive_watcher_event(
    rx: &std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
    watcher_state: &WatcherState,
) -> Option<notify::Result<notify::Event>> {
    match rx.recv() {
        Ok(event) => Some(event),
        Err(std::sync::mpsc::RecvError) => {
            watcher_state
                .available
                .store(false, std::sync::atomic::Ordering::Release);
            None
        }
    }
}

fn start_file_watcher(
    mtime: Arc<AtomicU64>,
    watch_paths: Vec<PathBuf>,
    watcher_state: Arc<WatcherState>,
) {
    use notify::{Config, RecommendedWatcher, Watcher};
    use std::sync::mpsc;

    let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let mut watcher: RecommendedWatcher = match Watcher::new(tx, Config::default()) {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!("Failed to start file watcher: {}.", e);
            return;
        }
    };
    let registered = register_watch_roots(&mut watcher, &watch_paths);
    if registered {
        if let Err(error) = mark_watcher_available(&watcher_state, &watch_paths, &mtime) {
            tracing::warn!("Cannot establish playground watcher snapshot: {error}.");
            return;
        }
    } else {
        watcher_state
            .available
            .store(false, std::sync::atomic::Ordering::Release);
    }

    let static_paths = watch_paths;

    loop {
        let Some(first) = receive_watcher_event(&rx, &watcher_state) else {
            tracing::debug!("File watcher disconnected.");
            return;
        };
        let batch = collect_watcher_batch(&rx, first, WATCHER_BATCH_WINDOW);
        let reconciled_first_event = watcher_state
            .reconcile_next_event
            .load(std::sync::atomic::Ordering::Acquire);
        let removed = match reconcile_watcher_batch(&batch, &static_paths, &mtime, &watcher_state) {
            Ok(removed) => removed,
            Err(error) => {
                tracing::warn!("Cannot reconcile playground watcher snapshot: {error}.");
                watcher_state
                    .available
                    .store(false, std::sync::atomic::Ordering::Release);
                false
            }
        };
        if removed {
            let registered = register_watch_roots(&mut watcher, &static_paths);
            if registered {
                let was_available = watcher_state.available.load(Ordering::Acquire);
                let snapshot_update = if was_available {
                    if !reconciled_first_event {
                        mtime.fetch_add(1, Ordering::Relaxed);
                    }
                    replace_fallback_snapshot(&static_paths, &watcher_state.snapshot)
                } else {
                    refresh_fallback_snapshot(&static_paths, &watcher_state.snapshot, &mtime)
                        .map(|_| ())
                };
                if let Err(error) = snapshot_update {
                    tracing::warn!("Cannot update playground watcher snapshot: {error}.");
                    watcher_state
                        .available
                        .store(false, std::sync::atomic::Ordering::Release);
                } else {
                    watcher_state
                        .reconcile_next_event
                        .store(true, std::sync::atomic::Ordering::Release);
                    watcher_state
                        .available
                        .store(true, std::sync::atomic::Ordering::Release);
                }
            } else {
                watcher_state
                    .available
                    .store(false, std::sync::atomic::Ordering::Release);
            }
        }
    }
}

fn host_header_name(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else if host.matches(':').count() > 1 {
        host
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h)
    }
}

fn host_is_loopback(host: &str) -> bool {
    let name = host_header_name(host);
    name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "::1"
}

async fn loopback_host_guard(
    req: axum::http::Request<Body>,
    next: axum::middleware::Next,
) -> Response {
    let host_ok = req
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(host_is_loopback)
        .unwrap_or(false);
    if !host_ok {
        return (StatusCode::FORBIDDEN, "Invalid Host header").into_response();
    }
    next.run(req).await
}

pub struct PlayToken {
    pub value: String,
    pub generated: bool,
}

pub fn token_for_bind(host: &str) -> Option<PlayToken> {
    token_for_bind_with_env(
        host,
        std::env::var("GRPCTESTIFY_PLAY_TOKEN").ok().as_deref(),
    )
}

fn token_for_bind_with_env(host: &str, configured_token: Option<&str>) -> Option<PlayToken> {
    if host_is_loopback(host) {
        return None;
    }
    match configured_token.map(str::trim).filter(|v| !v.is_empty()) {
        Some(value) => Some(PlayToken {
            value: value.to_string(),
            generated: false,
        }),
        None => Some(PlayToken {
            value: uuid::Uuid::new_v4().to_string(),
            generated: true,
        }),
    }
}

pub fn needs_token(path: &str) -> bool {
    path.starts_with("/api/")
}

pub(super) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let longest = a.len().max(b.len());
    for i in 0..longest {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

pub fn request_has_token(
    headers: &axum::http::HeaderMap,
    query: Option<&str>,
    expected: &str,
) -> bool {
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    if bearer.is_some_and(|given| ct_eq(given.as_bytes(), expected.as_bytes())) {
        return true;
    }
    query
        .into_iter()
        .flat_map(|q| q.split('&'))
        .filter_map(|pair| pair.split_once('='))
        .any(|(key, value)| key == "token" && ct_eq(value.as_bytes(), expected.as_bytes()))
}

pub fn build_app(state: Arc<PlayState>) -> Router {
    let base_routes = Router::new()
        .route("/", get(index_handler))
        .route("/assets/{*path}", get(static_handler))
        .route("/api/collections", get(api::list_collections))
        .route("/api/collections/{*path}", get(api::get_collection))
        .route("/api/save", post(api::save_collection))
        .route("/api/bench/compare", post(api::bench_compare))
        .route("/api/changed", get(api::changed_collections))
        .route(
            "/api/save-structured",
            post(api::save_collection_structured),
        )
        .route(
            "/api/preview-structured",
            post(api::preview_collection_structured),
        )
        .route("/api/fmt", post(api::format_content))
        .route("/api/complete", post(lsp_api::complete))
        .route("/api/hover", post(lsp_api::hover))
        .route("/api/snippets", get(lsp_api::snippets))
        .route("/api/explain", post(lsp_api::explain))
        .route("/api/eval/assert", post(eval_api::eval_assert))
        .route("/api/eval/query", post(eval_api::eval_query))
        .route("/api/eval/regex", post(eval_api::eval_regex))
        .route("/api/call", post(api::execute_call))
        .route("/api/run", post(api::execute_test))
        .route("/api/jobs", post(jobs::create_job))
        .route("/api/jobs", get(jobs::list_jobs))
        .route("/api/jobs/{id}", get(jobs::get_job))
        .route("/api/jobs/{id}/events", get(jobs::job_events))
        .route("/api/jobs/{id}/report/{name}", get(jobs::job_report))
        .route("/api/jobs/{id}/cancel", post(jobs::cancel_job))
        .route("/api/diagnostics", post(api::get_diagnostics))
        .route("/api/target-health", post(api::target_health))
        .route("/api/check", post(api::check_files))
        .route("/api/versions", post(api::file_versions))
        .route("/api/reflect", post(api::reflect_server))
        .route("/api/import-grpcurl", post(api::import_grpcurl))
        .route("/api/import-request-file", post(api::import_request_file))
        .route("/api/grpcurl", post(api::generate_grpcurl))
        .route("/api/call-command", post(api::generate_call_command))
        .route("/api/schema-fill", post(api::schema_fill))
        .route("/api/scaffold", post(api::scaffold))
        .route("/api/docs", post(api::docs))
        .route("/api/proto-source", post(api::proto_source))
        .route("/api/proto-upload", post(api::proto_upload))
        .route("/api/proto-files", get(api::proto_files))
        .route("/api/data-files", get(api::data_files))
        .route("/api/bench/profiles", get(api::bench_profiles))
        .route("/api/dir/{*path}", post(api::create_directory))
        .route("/api/move", post(api::move_item))
        .route("/api/rename-variable", post(api::rename_variable_endpoint))
        .route("/api/chain", post(api::chain_edit))
        .route("/api/collections/{*path}", delete(api::delete_collection))
        .route("/api/share", post(api::create_share))
        .route("/api/share/{id}", get(api::get_share))
        .route("/api/version", get(version_handler))
        .route("/api/health", get(health_handler))
        .route("/api/info", get(info_handler));

    let project_routes = Router::new()
        .route("/api/project/info", get(api::project_info))
        .route("/api/project/settings", get(api::project_get_settings))
        .route("/api/project/settings", put(api::project_put_settings))
        .route("/api/variables", get(api::list_variables))
        .route("/api/references/{*path}", get(api::list_references))
        .route("/api/project/env/list", get(api::project_env_list))
        .route("/api/project/env/{name}", get(api::project_env_get))
        .route("/api/project/env/{name}", put(api::project_env_put))
        .route("/api/project/env/{name}", delete(api::project_env_delete))
        .route(
            "/api/project/env/{name}/merged",
            get(api::project_env_merged),
        )
        .route(
            "/api/project/env/{name}/local",
            get(api::project_env_local_get),
        )
        .route(
            "/api/project/env/{name}/local",
            put(api::project_env_local_put),
        )
        .route(
            "/api/project/env/{name}/local",
            delete(api::project_env_local_delete),
        )
        .route("/api/project/history", get(api::project_history_get));

    base_routes
        .merge(project_routes)
        .route("/{*path}", get(spa_fallback))
        .layer(axum::middleware::from_fn(access_log_middleware))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

pub async fn start_play_server(host: &str, port: u16, dir: PathBuf) -> Result<()> {
    apif_plugins::trust::set_non_interactive();
    let project_root = project::detect_project(&dir);
    if let Some(root) = project_root.as_ref() {
        project::ensure_workbench_ignored(root);
    }

    let collections_dir = project_root
        .as_ref()
        .map(|r| r.join("collections"))
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| dir.clone());

    let collections_dirs = if let Some(ref root) = project_root {
        let mut dirs = vec![collections_dir.clone()];
        if let Ok(settings) = project::load_project_settings(root)
            && let Some(ref extra) = settings.collections
        {
            let root_canon = root.canonicalize().unwrap_or_else(|_| root.clone());
            for p in extra {
                let resolved = root.join(p);
                if !resolved.is_dir() {
                    continue;
                }
                match resolved.canonicalize() {
                    Ok(canon) if canon.starts_with(&root_canon) => dirs.push(resolved),
                    _ => tracing::warn!(
                        "ignoring collections entry outside the project root: {}",
                        resolved.display()
                    ),
                }
            }
        }
        dirs
    } else {
        vec![collections_dir.clone()]
    };

    let collections_dir_display = collections_dir.display().to_string();

    let collections_mtime = Arc::new(AtomicU64::new(0));
    let watch_paths = watch_roots(&collections_dirs, project_root.as_deref());
    let watcher_state = Arc::new(WatcherState::for_roots(&watch_paths));

    let w_mtime = collections_mtime.clone();
    let w_watcher_state = watcher_state.clone();
    tokio::task::spawn_blocking(move || {
        start_file_watcher(w_mtime, watch_paths, w_watcher_state);
    });

    let shares_dir = project_root
        .as_ref()
        .map(|r| r.join("shares"))
        .unwrap_or_else(|| dir.join("shares"));

    let state = Arc::new(PlayState {
        collections_dir,
        collections_dirs,
        shares_dir: shares_dir.clone(),
        project_root: project_root.clone(),
        project_settings: project_root
            .as_ref()
            .and_then(|r| project::load_project_settings(r).ok()),
        history_lock: tokio::sync::Mutex::new(()),
        write_lock: tokio::sync::Mutex::new(()),
        collections_mtime,
        jobs: Default::default(),
        watcher_state,
    });

    let sweep_root = project_root.clone();
    tokio::task::spawn_blocking(move || {
        let _ = project::cleanup_expired_shares(&shares_dir);
        if let Some(root) = sweep_root {
            project::prune_history_sessions(&root, project::KEEP_SESSIONS);
        }
    });

    let app = build_app(state);

    let bound_loopback = host_is_loopback(host);
    let app = if bound_loopback {
        app.layer(axum::middleware::from_fn(loopback_host_guard))
    } else {
        app
    };

    let token = token_for_bind(host);
    let app = match &token {
        Some(play_token) => {
            let expected = play_token.value.clone();
            app.layer(axum::middleware::from_fn(
                move |req: axum::http::Request<Body>, next: axum::middleware::Next| {
                    let expected = expected.clone();
                    async move {
                        if !needs_token(req.uri().path())
                            || request_has_token(req.headers(), req.uri().query(), &expected)
                        {
                            next.run(req).await
                        } else {
                            (
                                StatusCode::UNAUTHORIZED,
                                "This workbench is bound to a network address and needs its token — start it again to read the one it prints, or set GRPCTESTIFY_PLAY_TOKEN.",
                            )
                                .into_response()
                        }
                    }
                },
            ))
        }
        None => app,
    };

    let addr = if host.contains(':') && !host.starts_with('[') {
        format!("[{}]:{}", host, port)
    } else {
        format!("{}:{}", host, port)
    };
    let version = env!("CARGO_PKG_VERSION");
    println!();
    println!(
        "🎨 {bold}grpctestify play{reset} v{version}",
        bold = ansi!(ANSI_BOLD),
        version = version,
        reset = ansi!(ANSI_RESET),
    );
    match &token {
        Some(play_token) => {
            println!(
                "   {dim}➜{reset}  http://{host}:{port}/?token={token}",
                dim = ansi!(ANSI_BOLD),
                reset = ansi!(ANSI_RESET),
                host = host_header_name(host),
                port = port,
                token = play_token.value,
            );
            println!(
                "   {dim}bound to {host} — every request needs this token{reset}",
                dim = ansi!(ANSI_BOLD),
                reset = ansi!(ANSI_RESET),
                host = host,
            );
            if play_token.generated {
                println!(
                    "   {dim}set GRPCTESTIFY_PLAY_TOKEN to keep one across restarts{reset}",
                    dim = ansi!(ANSI_BOLD),
                    reset = ansi!(ANSI_RESET),
                );
            }
        }
        None => println!(
            "   {dim}➜{reset}  http://localhost:{port}",
            dim = ansi!(ANSI_BOLD),
            reset = ansi!(ANSI_RESET),
            port = port
        ),
    }
    if let Some(ref root) = project_root {
        println!("   project  {root}", root = root.display());
        if let Ok(envs) = project::list_env_files(root)
            && !envs.is_empty()
        {
            println!("   envs     {envs}", envs = envs.join(", "));
        }
    }
    println!("   dirs     {dir}", dir = collections_dir_display);
    println!(
        "   {dim}this release names the workspace differently, so tabs saved by an older \
         session are let go once{reset}",
        dim = ansi!(ANSI_BOLD),
        reset = ansi!(ANSI_RESET),
    );
    println!();

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watcher_test_state(root: PathBuf, watcher_state: Arc<WatcherState>) -> Arc<PlayState> {
        Arc::new(PlayState {
            collections_dir: root.clone(),
            collections_dirs: vec![root],
            shares_dir: PathBuf::new(),
            project_root: None,
            project_settings: None,
            history_lock: tokio::sync::Mutex::new(()),
            write_lock: tokio::sync::Mutex::new(()),
            collections_mtime: Arc::new(AtomicU64::new(0)),
            jobs: Default::default(),
            watcher_state,
        })
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn watcher_fallback_invalidates_once_per_snapshot_change() {
        let dir = tempfile::tempdir().expect("tempdir");
        let watcher_state = Arc::new(WatcherState::for_roots(&[dir.path().to_path_buf()]));
        let state = watcher_test_state(dir.path().to_path_buf(), watcher_state);

        assert_eq!(
            info_handler(State(state.clone())).await.0.collections_mtime,
            0
        );
        std::fs::write(dir.path().join("suite.gctf"), "content").expect("create collection");
        assert_eq!(
            info_handler(State(state.clone())).await.0.collections_mtime,
            1
        );
        assert_eq!(
            info_handler(State(state.clone())).await.0.collections_mtime,
            1
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn watcher_fallback_does_not_invalidate_unchanged_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let watcher_state = Arc::new(WatcherState::for_roots(&[dir.path().to_path_buf()]));
        let state = watcher_test_state(dir.path().to_path_buf(), watcher_state);

        let _ = info_handler(State(state.clone())).await;
        let response = info_handler(State(state)).await;

        assert_eq!(response.0.collections_mtime, 0);
    }

    #[cfg(not(miri))]
    #[test]
    fn watcher_fallback_handles_partial_registration_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing");
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut watcher: notify::RecommendedWatcher =
            notify::Watcher::new(tx, notify::Config::default()).expect("create watcher");

        assert!(!register_watch_roots(
            &mut watcher,
            &[dir.path().to_path_buf(), missing]
        ));
    }

    #[test]
    fn watcher_fallback_disables_after_event_channel_disconnect() {
        let watcher_state = WatcherState::default();
        watcher_state.available.store(true, Ordering::Release);
        let (tx, rx) = std::sync::mpsc::channel();
        drop(tx);

        assert!(receive_watcher_event(&rx, &watcher_state).is_none());
        assert!(!watcher_state.available.load(Ordering::Acquire));
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn watcher_fallback_stops_after_watcher_recovers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let file = root.join("suite.gctf");
        std::fs::write(&file, "a").expect("create collection");
        let watcher_state = Arc::new(WatcherState::for_roots(std::slice::from_ref(&root)));
        watcher_state.available.store(true, Ordering::Release);
        let state = watcher_test_state(root, watcher_state);

        std::fs::write(file, "longer").expect("modify collection");
        let response = info_handler(State(state.clone())).await;
        assert_eq!(response.0.collections_mtime, 0);

        state
            .watcher_state
            .available
            .store(false, Ordering::Release);
        let response = info_handler(State(state)).await;
        assert_eq!(response.0.collections_mtime, 1);
    }

    #[tokio::test]
    async fn watcher_fallback_scan_error_does_not_fail_info() {
        let invalid_root = PathBuf::from("\0");
        let watcher_state = Arc::new(WatcherState::for_roots(std::slice::from_ref(&invalid_root)));
        let state = watcher_test_state(invalid_root, watcher_state);

        let response = info_handler(State(state)).await;

        assert_eq!(response.0.status, "ok");
        assert_eq!(response.0.collections_mtime, 0);
    }

    #[cfg(not(miri))]
    #[test]
    fn watcher_fallback_reconciles_snapshot_before_enabling_watcher() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let file = root.join("suite.gctf");
        std::fs::write(&file, "a").expect("create collection");
        let watcher_state = WatcherState::for_roots(std::slice::from_ref(&root));
        let mtime = AtomicU64::new(0);

        std::fs::write(file, "longer").expect("modify collection during startup");
        mark_watcher_available(&watcher_state, std::slice::from_ref(&root), &mtime)
            .expect("reconcile before enabling");

        assert!(watcher_state.available.load(Ordering::Acquire));
        assert_eq!(mtime.load(Ordering::Relaxed), 1);

        let queued = [Ok(notify::Event::new(notify::EventKind::Modify(
            notify::event::ModifyKind::Any,
        )))];
        reconcile_watcher_batch(&queued, std::slice::from_ref(&root), &mtime, &watcher_state)
            .expect("reconcile queued startup event");
        assert_eq!(mtime.load(Ordering::Relaxed), 1);
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn watcher_fallback_deduplicates_events_from_partial_registration() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let watcher_state = Arc::new(WatcherState::for_roots(std::slice::from_ref(&root)));
        let state = watcher_test_state(root, watcher_state.clone());
        std::fs::write(dir.path().join("suite.gctf"), "content").expect("create collection");
        let events = [Ok(notify::Event::new(notify::EventKind::Create(
            notify::event::CreateKind::Any,
        )))];

        assert!(!apply_watcher_batch(
            &events,
            &state.collections_mtime,
            &watcher_state,
            false
        ));
        assert_eq!(state.collections_mtime.load(Ordering::Relaxed), 0);
        assert_eq!(
            info_handler(State(state.clone())).await.0.collections_mtime,
            1
        );
        assert_eq!(info_handler(State(state)).await.0.collections_mtime, 1);
    }

    #[cfg(not(miri))]
    #[test]
    fn watcher_fallback_snapshot_ignores_unrelated_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let nested = root.join("nested");
        std::fs::create_dir(&nested).expect("nested directory");
        for name in [".env.local", "settings.json", "suite.gctf", "notes.md"] {
            std::fs::write(root.join(name), "content").expect("write test file");
        }
        std::fs::write(nested.join("nested.gctf"), "content").expect("write nested collection");

        let snapshot = collect_watched_files(&[root.to_path_buf(), nested.clone()])
            .expect("collect watched files");

        assert_eq!(snapshot.len(), 4);
        assert!(snapshot.contains_key(&root.join(".env.local")));
        assert!(snapshot.contains_key(&root.join("settings.json")));
        assert!(snapshot.contains_key(&root.join("suite.gctf")));
        assert!(snapshot.contains_key(&nested.join("nested.gctf")));
        assert!(!snapshot.contains_key(&root.join("notes.md")));

        let missing = collect_watched_files(&[root.join("missing")]).expect("missing root");
        assert!(missing.is_empty());
    }

    #[cfg(not(miri))]
    #[test]
    fn watcher_fallback_snapshot_detects_create_modify_delete() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let initial = collect_watched_files(std::slice::from_ref(&root)).expect("initial scan");
        let file = root.join("suite.gctf");

        std::fs::write(&file, "a").expect("create collection");
        let created = collect_watched_files(std::slice::from_ref(&root)).expect("created scan");
        assert_eq!(created.len(), 1);
        assert_ne!(initial, created);

        std::fs::write(&file, "longer").expect("modify collection");
        let modified = collect_watched_files(std::slice::from_ref(&root)).expect("modified scan");
        assert_ne!(created, modified);

        std::fs::remove_file(file).expect("delete collection");
        let deleted = collect_watched_files(std::slice::from_ref(&root)).expect("deleted scan");
        assert!(deleted.is_empty());
        assert_ne!(modified, deleted);
    }

    #[cfg(not(miri))]
    #[test]
    fn watcher_fallback_snapshot_uses_initial_baseline_and_invalidates_changes_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let snapshot = std::sync::Mutex::new(None);
        let mtime = AtomicU64::new(0);
        let roots = std::slice::from_ref(&root);

        assert!(!refresh_fallback_snapshot(roots, &snapshot, &mtime).expect("baseline scan"));
        assert_eq!(mtime.load(Ordering::Relaxed), 0);

        let file = root.join("suite.gctf");
        std::fs::write(&file, "a").expect("create collection");
        assert!(refresh_fallback_snapshot(roots, &snapshot, &mtime).expect("create scan"));
        assert_eq!(mtime.load(Ordering::Relaxed), 1);
        assert!(!refresh_fallback_snapshot(roots, &snapshot, &mtime).expect("unchanged scan"));
        assert_eq!(mtime.load(Ordering::Relaxed), 1);

        std::fs::write(&file, "longer").expect("modify collection");
        assert!(refresh_fallback_snapshot(roots, &snapshot, &mtime).expect("modify scan"));
        assert_eq!(mtime.load(Ordering::Relaxed), 2);

        std::fs::remove_file(file).expect("delete collection");
        assert!(refresh_fallback_snapshot(roots, &snapshot, &mtime).expect("delete scan"));
        assert_eq!(mtime.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn watcher_batches_collect_already_queued_events() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Ok(notify::Event::new(notify::EventKind::Any)))
            .unwrap();
        tx.send(Ok(notify::Event::new(notify::EventKind::Any)))
            .unwrap();
        drop(tx);

        let first = rx.recv().unwrap();
        let batch = collect_watcher_batch(&rx, first, std::time::Duration::from_millis(100));

        assert_eq!(batch.len(), 2);
    }

    #[test]
    fn watcher_batch_invalidates_once_and_reports_removal() {
        let mtime = std::sync::atomic::AtomicU64::new(0);
        let watcher_state = WatcherState::default();
        watcher_state.available.store(true, Ordering::Release);
        let events = [
            Ok(notify::Event::new(notify::EventKind::Create(
                notify::event::CreateKind::Any,
            ))),
            Err(notify::Error::generic("watch failure")),
        ];

        assert!(!apply_watcher_batch(&events, &mtime, &watcher_state, false));
        assert_eq!(mtime.load(Ordering::Relaxed), 1);

        let removal = [Ok(notify::Event::new(notify::EventKind::Remove(
            notify::event::RemoveKind::Any,
        )))];
        assert!(apply_watcher_batch(&removal, &mtime, &watcher_state, false));
        assert_eq!(mtime.load(Ordering::Relaxed), 1);

        assert!(!apply_watcher_batch(&[], &mtime, &watcher_state, false));
        assert_eq!(mtime.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn test_host_header_name() {
        assert_eq!(host_header_name("localhost"), "localhost");
        assert_eq!(host_header_name("localhost:4755"), "localhost");
        assert_eq!(host_header_name("127.0.0.1:4755"), "127.0.0.1");
        assert_eq!(host_header_name("[::1]:4755"), "::1");
        assert_eq!(host_header_name("[::1]"), "::1");
        assert_eq!(host_header_name("::1"), "::1");
        assert_eq!(host_header_name("evil.example:4755"), "evil.example");
    }

    #[test]
    fn a_network_bind_asks_for_a_token_and_loopback_does_not() {
        assert!(token_for_bind("127.0.0.1").is_none());
        assert!(token_for_bind("localhost").is_none());
        assert!(token_for_bind("[::1]").is_none());

        let made = token_for_bind_with_env("0.0.0.0", None).expect("a network bind needs one");
        assert!(made.generated);
        assert!(made.value.len() >= 32, "{}", made.value);

        let given = token_for_bind_with_env("0.0.0.0", Some("  chosen-by-the-operator  "))
            .expect("a network bind needs one");
        assert!(!given.generated);
        assert_eq!(given.value, "chosen-by-the-operator");
    }

    #[test]
    fn the_token_guards_the_data_and_not_the_page_that_reads_it() {
        assert!(needs_token("/api/collections"));
        assert!(needs_token("/api/jobs/1/events"));
        assert!(!needs_token("/"));
        assert!(!needs_token("/assets/index-abc.js"));
        assert!(!needs_token("/c/auth/login.gctf"));
    }

    #[test]
    fn a_request_carries_its_token_in_a_header_or_in_the_url() {
        let mut headers = axum::http::HeaderMap::new();
        assert!(!request_has_token(&headers, None, "secret"));
        assert!(!request_has_token(&headers, Some("token=other"), "secret"));

        headers.insert(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Bearer secret"),
        );
        assert!(request_has_token(&headers, None, "secret"));

        let empty = axum::http::HeaderMap::new();
        assert!(request_has_token(&empty, Some("token=secret"), "secret"));
        assert!(request_has_token(
            &empty,
            Some("since=1&token=secret"),
            "secret"
        ));
        assert!(!request_has_token(&empty, Some("token=secre"), "secret"));
    }

    #[test]
    fn test_host_is_loopback() {
        assert!(host_is_loopback("localhost"));
        assert!(host_is_loopback("LOCALHOST:4755"));
        assert!(host_is_loopback("127.0.0.1:4755"));
        assert!(host_is_loopback("[::1]:4755"));
        assert!(host_is_loopback("::1"));
        assert!(!host_is_loopback("evil.example"));
        assert!(!host_is_loopback("evil.example:4755"));
        assert!(!host_is_loopback("192.168.1.10:4755"));
        assert!(!host_is_loopback("127.0.0.1.evil.example"));
        assert!(!host_is_loopback(""));
    }

    #[test]
    fn the_access_log_never_prints_a_token() {
        assert_eq!(redact_query("token=abc123"), "token=<redacted>");
        assert_eq!(
            redact_query("since=1&token=abc123&x=y"),
            "since=1&token=<redacted>&x=y"
        );
        assert_eq!(redact_query("since=1"), "since=1");
        assert_eq!(redact_query("tokens=abc"), "tokens=abc");
    }

    #[test]
    fn tokens_compare_without_leaking_where_they_differ() {
        assert!(ct_eq(b"secret", b"secret"));
        assert!(!ct_eq(b"secret", b"secreT"));
        assert!(!ct_eq(b"secret", b"secre"));
        assert!(!ct_eq(b"", b"a"));
        assert!(!ct_eq(b"", &[0u8; 256]));
        assert!(ct_eq(b"", b""));
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn the_workspace_identity_names_the_folder_and_not_where_it_lives() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inner = dir.path().join("app");
        std::fs::create_dir_all(&inner).expect("mkdir");
        let identity = workspace_identity(&inner);
        assert!(identity.starts_with("app#"), "{identity}");
        assert_eq!(identity.len(), "app#".len() + 8, "{identity}");
        assert!(
            !identity.contains(&*dir.path().to_string_lossy()),
            "{identity}"
        );
        assert_eq!(identity, workspace_identity(&inner));

        let other = tempfile::tempdir().expect("tempdir");
        let same_name = other.path().join("app");
        std::fs::create_dir_all(&same_name).expect("mkdir");
        assert_ne!(identity, workspace_identity(&same_name));
    }
}
