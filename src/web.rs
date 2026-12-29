use crate::metrics::PROMETHEUS_CONTENT_TYPE;
use crate::workers::AppState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::time::{Instant, interval};
use tower_http::trace::TraceLayer;

const INDEX_HTML: &str = include_str!("../ui/dist/index.html");

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/metrics", get(api_metrics))
        .route("/api/ws", get(api_ws))
        .route("/api/status", get(api_status))
        .route("/api/pause", post(api_pause))
        .route("/api/circuit/reset", post(api_circuit_reset))
        .route("/api/sync", post(api_sync))
        .route("/api/bandcamp/sync", post(api_bandcamp_sync))
        .route("/api/bandcamp/collection", get(api_bandcamp_collection))
        .route("/api/bandcamp/pull", post(api_bandcamp_pull))
        .route("/api/albums", get(api_list_albums))
        .route("/api/albums/{id}", get(api_get_album))
        .route("/api/albums/{id}/search", post(api_queue_album_search))
        .route("/api/albums/{id}/reset", post(api_reset_album))
        .route("/api/albums/{id}/ignore", post(api_ignore_album))
        .route("/api/albums/{id}/tidal", post(api_grab_tidal_manual))
        .route("/api/candidates/{id}/grab", post(api_grab_candidate))
        .route("/api/downloads", get(api_list_downloads))
        .route("/api/downloads/{id}/reimport", post(api_reimport_download))
        .route("/api/denylist", get(api_list_denylist).post(api_add_denylist))
        .route("/api/denylist/{id}", delete(api_delete_denylist))
        .route("/api/events", get(api_list_events))
        .route("/api/notifications/test", post(api_test_notification))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            track_http_metrics,
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn track_http_metrics(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let method = req.method().as_str().to_string();
    let resp = next.run(req).await;
    state
        .metrics
        .record_http_request(&method, resp.status().as_u16());
    resp
}

async fn api_metrics(State(state): State<AppState>) -> impl IntoResponse {
    let body = state.metrics.render(&state);
    (StatusCode::OK, [(CONTENT_TYPE, PROMETHEUS_CONTENT_TYPE)], body)
}

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn api_ws(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws(socket, state))
}

async fn handle_ws(mut socket: WebSocket, state: AppState) {
    let mut rx = state.db.subscribe();
    let mut heartbeat = interval(Duration::from_secs(5));
    let mut last_sent = Instant::now() - Duration::from_secs(1);

    if socket.send(Message::Text("refresh".into())).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            res = rx.recv() => {
                match res {
                    Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if last_sent.elapsed() >= Duration::from_millis(300) {
                            last_sent = Instant::now();
                            if socket.send(Message::Text("refresh".into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = heartbeat.tick() => {
                if socket.send(Message::Text("tick".into())).await.is_err() {
                    break;
                }
            }
            msg = socket.recv() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}

#[derive(Serialize)]
struct ServiceHealth {
    connected: bool,
    detail: Option<String>,
}

async fn api_status(State(state): State<AppState>) -> impl IntoResponse {
    let lidarr_health = match state.lidarr.system_status().await {
        Ok(s) => ServiceHealth {
            connected: true,
            detail: s.version,
        },
        Err(e) => ServiceHealth {
            connected: false,
            detail: Some(e.to_string()),
        },
    };

    let slskd_health = match &state.slskd {
        Some(client) => match client.application_state().await {
            Ok(app) => {
                let srv = app.server;
                let ok = srv
                    .as_ref()
                    .map(|s| s.is_connected.unwrap_or(false) && s.is_logged_in.unwrap_or(false))
                    .unwrap_or(false);
                state.metrics.set_slskd_connected(ok);
                let detail = srv.and_then(|s| s.state).or_else(|| app.version.and_then(|v| v.current));
                ServiceHealth {
                    connected: ok,
                    detail,
                }
            }
            Err(e) => {
                state.metrics.set_slskd_connected(false);
                ServiceHealth {
                    connected: false,
                    detail: Some(e.to_string()),
                }
            }
        },
        None => ServiceHealth {
            connected: false,
            detail: Some("disabled".to_string()),
        },
    };

    let tidal_health = state.tidal.health();
    let bandcamp_health = state.bandcamp.health();
    let rate_limit = state.limiter.status();
    let counts = state.db.status_counts().ok();
    let active_downloads = state.db.active_download_count().unwrap_or(0);

    Json(serde_json::json!({
        "lidarr": lidarr_health,
        "slskd": slskd_health,
        "tidal": tidal_health,
        "bandcamp": bandcamp_health,
        "rate_limit": rate_limit,
        "counts": counts,
        "active_downloads": active_downloads,
        "max_concurrent_downloads": state.cfg.matching.max_concurrent_downloads,
        "sources": state.cfg.sources,
        "discord_configured": state.notifier.is_configured(),
    }))
}

#[derive(Deserialize)]
struct PauseBody {
    paused: bool,
}

async fn api_pause(
    State(state): State<AppState>,
    Json(body): Json<PauseBody>,
) -> impl IntoResponse {
    state.limiter.set_paused(body.paused);
    state.db.log_event(
        "info",
        None,
        if body.paused {
            "searching paused via web ui"
        } else {
            "searching resumed via web ui"
        },
    );
    Json(serde_json::json!({ "paused": body.paused }))
}

async fn api_circuit_reset(State(state): State<AppState>) -> impl IntoResponse {
    state.limiter.reset_circuit_breaker();
    state
        .db
        .log_event("info", None, "slskd circuit breaker reset via web ui");
    Json(serde_json::json!({ "ok": true }))
}

async fn api_sync(State(state): State<AppState>) -> impl IntoResponse {
    state.sync_notify.notify_one();
    Json(serde_json::json!({ "ok": true }))
}

async fn api_bandcamp_sync(State(state): State<AppState>) -> impl IntoResponse {
    state.bandcamp_sync_notify.notify_one();
    Json(serde_json::json!({ "ok": true }))
}

#[derive(Deserialize)]
struct BandcampQuery {
    q: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

async fn api_bandcamp_collection(
    State(state): State<AppState>,
    Query(q): Query<BandcampQuery>,
) -> impl IntoResponse {
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0);
    let (items, total) = state.bandcamp.list_collection(q.q.as_deref(), limit, offset);
    Json(serde_json::json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
    }))
}

#[derive(Deserialize)]
struct BandcampPullBody {
    item_key: String,
    mode: Option<String>,
}

async fn api_bandcamp_pull(
    State(state): State<AppState>,
    Json(body): Json<BandcampPullBody>,
) -> impl IntoResponse {
    let res = match body.mode.as_deref() {
        Some("lidarr") => state.pull_bandcamp_via_lidarr(body.item_key.trim()).await,
        _ => state.pull_bandcamp_direct(body.item_key.trim()).await,
    };
    match res {
        Ok(dest) => Json(serde_json::json!({ "ok": true, "destination": dest })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct AlbumQuery {
    status: Option<String>,
    q: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn api_list_albums(
    State(state): State<AppState>,
    Query(q): Query<AlbumQuery>,
) -> impl IntoResponse {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    match state
        .db
        .list_albums(q.status.as_deref(), q.q.as_deref(), limit, offset)
    {
        Ok(albums) => Json(serde_json::json!({ "albums": albums })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn api_get_album(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    let album = match state.db.get_album(id) {
        Ok(Some(a)) => a,
        Ok(None) => return (StatusCode::NOT_FOUND, "album not found").into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let candidates = state.db.list_album_candidates(id).unwrap_or_default();
    let searches = state.db.list_album_searches(id).unwrap_or_default();
    Json(serde_json::json!({
        "album": album,
        "candidates": candidates,
        "searches": searches,
    }))
    .into_response()
}

async fn api_queue_album_search(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    match state.db.queue_album_manual(id) {
        Ok(_) => {
            state
                .db
                .log_event("info", Some(id), "queued for priority search via web ui");
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn api_reset_album(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    match state.db.reset_album_backoff(id) {
        Ok(_) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct IgnoreBody {
    ignored: bool,
}

async fn api_ignore_album(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<IgnoreBody>,
) -> impl IntoResponse {
    match state.db.set_album_ignored(id, body.ignored) {
        Ok(_) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct TidalGrabBody {
    target: String,
}

async fn api_grab_tidal_manual(
    State(state): State<AppState>,
    Path(album_id): Path<i64>,
    Json(body): Json<TidalGrabBody>,
) -> impl IntoResponse {
    if body.target.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "target tidal album id or url is required").into_response();
    }
    match state
        .start_tidal_download(album_id, None, body.target.trim())
        .await
    {
        Ok(dl_id) => Json(serde_json::json!({ "download_id": dl_id })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

async fn api_grab_candidate(
    State(state): State<AppState>,
    Path(candidate_id): Path<i64>,
) -> impl IntoResponse {
    let cand = match state.db.get_candidate(candidate_id) {
        Ok(Some(c)) => c,
        Ok(None) => return (StatusCode::NOT_FOUND, "candidate not found").into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    match state.grab_candidate(&cand).await {
        Ok(dl_id) => Json(serde_json::json!({ "download_id": dl_id })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct DownloadsQuery {
    active_only: Option<bool>,
}

async fn api_list_downloads(
    State(state): State<AppState>,
    Query(q): Query<DownloadsQuery>,
) -> impl IntoResponse {
    match state.db.list_downloads(q.active_only.unwrap_or(false), 100) {
        Ok(downloads) => Json(serde_json::json!({ "downloads": downloads })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn api_reimport_download(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    match state.reimport_download(id).await {
        Ok(cmd_id) => Json(serde_json::json!({ "command_id": cmd_id })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

async fn api_list_denylist(State(state): State<AppState>) -> impl IntoResponse {
    match state.db.list_denylist() {
        Ok(entries) => Json(serde_json::json!({ "denylist": entries })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct AddDenylistBody {
    kind: String,
    username: String,
    directory: Option<String>,
    reason: Option<String>,
}

async fn api_add_denylist(
    State(state): State<AppState>,
    Json(body): Json<AddDenylistBody>,
) -> impl IntoResponse {
    let kind = if body.kind == "directory" {
        "directory"
    } else {
        "user"
    };
    match state.db.add_denylist(
        kind,
        body.username.trim(),
        body.directory.as_deref().filter(|s| !s.trim().is_empty()),
        body.reason.as_deref().unwrap_or("added via web ui"),
    ) {
        Ok(_) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn api_delete_denylist(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    match state.db.remove_denylist(id) {
        Ok(_) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn api_list_events(State(state): State<AppState>) -> impl IntoResponse {
    match state.db.list_events(100) {
        Ok(events) => Json(serde_json::json!({ "events": events })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn api_test_notification(State(state): State<AppState>) -> impl IntoResponse {
    match state.notifier.send_test().await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}
