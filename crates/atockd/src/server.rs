use crate::state::DaemonState;
use atock_core::protocol::{
    ApiError, CancelRequest, ClientExecMsg, DaemonExecMsg, EditTaskRequest, EtaQueryResponse,
    PauseRequest, ReorderQueueRequest, SetPriorityRequest, SubmitBgRequest, SubmitBgResponse,
    TaskEtaRow,
};
use atock_core::watchdog::{
    PingTaskRequest, WatchdogCheckResponse, WatchdogLeaseRequest, WatchdogMemoryRequest,
    WatchdogNoteRequest, WatchdogState, WatchdogSuspect,
};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::{self, Stream};
use serde::Deserialize;
use std::convert::Infallible;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio_stream::StreamExt as TokioStreamExt;
use tokio_stream::wrappers::BroadcastStream;

#[derive(Clone)]
struct ApiState {
    daemon: Arc<DaemonState>,
    require_auth: bool,
}

pub fn build_router(daemon: Arc<DaemonState>, require_auth: bool) -> Router {
    let st = ApiState {
        daemon,
        require_auth,
    };
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/snapshot", get(get_snapshot))
        .route("/v1/cluster", get(get_cluster))
        .route("/v1/events", get(events_local))
        .route("/v1/cluster/events", get(events_cluster))
        .route("/v1/alerts", get(events_alerts))
        .route("/v1/eta", get(get_eta))
        .route("/v1/tasks", post(submit_bg))
        .route("/v1/tasks/{id}", get(get_task).patch(edit_task))
        .route("/v1/tasks/{id}/edit", post(edit_task))
        .route("/v1/tasks/{id}/logs", get(get_task_logs))
        .route("/v1/tasks/{id}/priority", post(set_priority))
        .route("/v1/tasks/{id}/cancel", post(cancel_task))
        .route("/v1/tasks/{id}/ping", post(ping_task))
        .route("/v1/queue/reorder", post(reorder_queue))
        .route("/v1/host/pause", post(pause_host))
        .route("/v1/host/resume", post(resume_host))
        // Decentralized watchdog routes
        .route("/v1/watchdog/state", get(get_watchdog_state))
        .route("/v1/watchdog/sync", post(sync_watchdog_state))
        .route("/v1/watchdog/lease", post(acquire_watchdog_lease))
        .route("/v1/watchdog/notes", post(add_watchdog_note))
        .route("/v1/watchdog/memory", post(upsert_watchdog_memory))
        .route("/v1/watchdog/suspects", get(get_local_watchdog_suspects))
        .route("/v1/watchdog/check", get(get_cluster_watchdog_check))
        // Local UI proxy routes to control any configured peer (using local daemon's cluster token)
        .route("/v1/peers/{host}/tasks/{id}/cancel", post(proxy_peer_cancel))
        .route("/v1/peers/{host}/tasks/{id}/edit", post(proxy_peer_edit))
        .route("/v1/peers/{host}/tasks/{id}/logs", get(proxy_peer_logs))
        .route("/v1/peers/{host}/tasks/{id}/ping", post(proxy_peer_ping))
        .route("/v1/peers/{host}/queue/reorder", post(proxy_peer_reorder))
        .route("/v1/peers/{host}/host/pause", post(proxy_peer_pause))
        .route("/v1/peers/{host}/host/resume", post(proxy_peer_resume))
        .with_state(st)
}

fn check_auth(st: &ApiState, headers: &HeaderMap) -> Result<(), Response> {
    if !st.require_auth {
        return Ok(());
    }
    let expected = format!("Bearer {}", st.daemon.token);
    let ok = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(|v| v == expected)
        .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(api_err(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid bearer token",
        ))
    }
}

fn api_err(status: StatusCode, code: &str, msg: impl Into<String>) -> Response {
    (
        status,
        Json(ApiError {
            code: code.to_string(),
            message: msg.into(),
            hint: None,
        }),
    )
        .into_response()
}

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": true }))
}

async fn get_snapshot(State(st): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    Json(st.daemon.local_snapshot().await).into_response()
}

async fn get_cluster(State(st): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    Json(st.daemon.cluster_snapshot().await).into_response()
}

async fn events_local(State(st): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    let initial = st.daemon.local_snapshot().await;
    let rx = st.daemon.local_tx.subscribe();

    let first = stream::once(async move {
        Ok::<Event, Infallible>(
            Event::default().data(serde_json::to_string(&initial).unwrap_or_default()),
        )
    });
    let rest = BroadcastStream::new(rx).filter_map(|res| match res {
        Ok(snap) => Some(Ok::<Event, Infallible>(
            Event::default().data(serde_json::to_string(&snap).unwrap_or_default()),
        )),
        Err(_) => None,
    });
    let combined: std::pin::Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
        Box::pin(first.chain(rest));

    Sse::new(combined)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

async fn events_cluster(State(st): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    let initial = st.daemon.cluster_snapshot().await;
    let rx = st.daemon.cluster_tx.subscribe();

    let first = stream::once(async move {
        Ok::<Event, Infallible>(
            Event::default().data(serde_json::to_string(&initial).unwrap_or_default()),
        )
    });
    let rest = BroadcastStream::new(rx).filter_map(|res| match res {
        Ok(snap) => Some(Ok::<Event, Infallible>(
            Event::default().data(serde_json::to_string(&snap).unwrap_or_default()),
        )),
        Err(_) => None,
    });
    let combined: std::pin::Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
        Box::pin(first.chain(rest));

    Sse::new(combined)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

async fn events_alerts(State(st): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    let rx = st.daemon.alert_tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|res| match res {
        Ok(alert) => Some(Ok::<Event, Infallible>(
            Event::default().data(serde_json::to_string(&alert).unwrap_or_default()),
        )),
        Err(_) => None,
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

#[derive(Deserialize)]
struct EtaParams {
    cwd: Option<String>,
}

async fn get_eta(
    State(st): State<ApiState>,
    headers: HeaderMap,
    Query(q): Query<EtaParams>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    let cwd = q.cwd.unwrap_or_default();
    let snap = st.daemon.local_snapshot().await;

    let matches_cwd = |task_cwd: &str, task_git: Option<&str>| -> bool {
        if cwd.is_empty() {
            return true;
        }
        task_cwd == cwd
            || task_cwd.starts_with(&format!("{cwd}/"))
            || cwd.starts_with(&format!("{task_cwd}/"))
            || task_git
                .map(|g| g == cwd || cwd.starts_with(&format!("{g}/")) || g.starts_with(&format!("{cwd}/")))
                .unwrap_or(false)
    };

    let matching_running = snap
        .running
        .iter()
        .filter(|t| matches_cwd(&t.cwd, t.git_root.as_deref()))
        .cloned()
        .collect();

    let mut matching_queued = Vec::new();
    for t in &snap.queued {
        if matches_cwd(&t.cwd, t.git_root.as_deref()) {
            if let Some(est) = snap.queued_estimates.get(&t.id) {
                matching_queued.push(TaskEtaRow {
                    task: t.clone(),
                    position: est.position,
                    wait_secs: est.wait_secs,
                    active_remaining_secs: est.active_remaining_secs,
                    queue_wait_secs: est.queue_wait_secs,
                    paused_assumption: est.paused_assumption,
                    est_start_at: est.est_start_at,
                    est_finish_at: est.est_finish_at,
                    blocked_by: est.blocked_by.clone(),
                });
            }
        }
    }

    Json(EtaQueryResponse {
        host: snap.host,
        cwd,
        matching_running,
        matching_queued,
        new_task_eta: snap.next_slot_eta,
    })
    .into_response()
}

async fn submit_bg(
    State(st): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<SubmitBgRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    match st.daemon.enqueue_bg(req.spec).await {
        Ok((task, position, wait_secs)) => Json(SubmitBgResponse {
            task,
            position,
            wait_secs,
        })
        .into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, "enqueue_failed", e.to_string()),
    }
}

async fn get_task(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<u64>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    match st.daemon.get_task(id).await {
        Ok(Some(t)) => Json(t).into_response(),
        Ok(None) => api_err(StatusCode::NOT_FOUND, "not_found", format!("task #{id} not found")),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    }
}

#[derive(Deserialize)]
struct LogParams {
    tail: Option<usize>,
}

async fn get_task_logs(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<u64>,
    Query(q): Query<LogParams>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    match st.daemon.get_task(id).await {
        Ok(Some(t)) => {
            let Some(path) = t.log_path else {
                return (StatusCode::OK, "(no log captured for this task)\n").into_response();
            };
            match std::fs::read_to_string(&path) {
                Ok(content) => {
                    let out = if let Some(n) = q.tail {
                        let lines: Vec<&str> = content.lines().collect();
                        let start = lines.len().saturating_sub(n);
                        lines[start..].join("\n")
                    } else {
                        content
                    };
                    (StatusCode::OK, out).into_response()
                }
                Err(_) => (StatusCode::OK, "(no output yet)\n").into_response(),
            }
        }
        Ok(None) => api_err(StatusCode::NOT_FOUND, "not_found", format!("task #{id} not found")),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    }
}

async fn edit_task(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<u64>,
    Json(req): Json<EditTaskRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    match st.daemon.edit_task(id, req).await {
        Ok(t) => Json(t).into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, "edit_error", e.to_string()),
    }
}

async fn set_priority(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<u64>,
    Json(req): Json<SetPriorityRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    match st.daemon.set_priority(id, req.priority).await {
        Ok(t) => Json(t).into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, "priority_error", e.to_string()),
    }
}

async fn reorder_queue(
    State(st): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<ReorderQueueRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    match st.daemon.reorder_queue(&req.task_ids).await {
        Ok(tasks) => Json(tasks).into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, "reorder_error", e.to_string()),
    }
}

async fn cancel_task(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<u64>,
    Json(req): Json<CancelRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    match st.daemon.cancel_task(id, req.force, req.reason).await {
        Ok(t) => Json(t).into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, "cancel_error", e.to_string()),
    }
}

async fn ping_task(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<u64>,
    Json(req): Json<PingTaskRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    match st.daemon.ping_task(id, req.message, req.from).await {
        Ok(t) => Json(t).into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, "ping_error", e.to_string()),
    }
}

async fn proxy_peer_ping(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath((host, id)): AxumPath<(String, u64)>,
    Json(req): Json<PingTaskRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    if host == st.daemon.config.host.name {
        return match st.daemon.ping_task(id, req.message, req.from).await {
            Ok(t) => Json(t).into_response(),
            Err(e) => api_err(StatusCode::BAD_REQUEST, "ping_error", e.to_string()),
        };
    }
    forward_to_peer(
        &st,
        &host,
        &format!("/v1/tasks/{id}/ping"),
        serde_json::to_value(req).unwrap_or_default(),
    )
    .await
}

async fn get_watchdog_state(State(st): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    Json(st.daemon.watchdog_state().await).into_response()
}

async fn sync_watchdog_state(
    State(st): State<ApiState>,
    headers: HeaderMap,
    Json(incoming): Json<WatchdogState>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    let merged = st.daemon.merge_watchdog_state(&incoming).await;
    Json(merged).into_response()
}

fn spawn_replicate_watchdog(daemon: Arc<DaemonState>, state: WatchdogState) {
    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        for pcfg in daemon.config.peers.values() {
            if let Some(ref direct) = pcfg.direct {
                let url = format!("{}/v1/watchdog/sync", direct.trim_end_matches('/'));
                if let Ok(resp) = client
                    .post(&url)
                    .bearer_auth(&daemon.token)
                    .json(&state)
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(peer_state) = resp.json::<WatchdogState>().await {
                            daemon.merge_watchdog_state(&peer_state).await;
                        }
                    }
                }
            }
        }
    });
}

async fn acquire_watchdog_lease(
    State(st): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<WatchdogLeaseRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    let (acquired, state) = st.daemon.acquire_watchdog_lease(req).await;
    if acquired {
        spawn_replicate_watchdog(Arc::clone(&st.daemon), state.clone());
    }
    Json(serde_json::json!({ "acquired": acquired, "state": state })).into_response()
}

async fn add_watchdog_note(
    State(st): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<WatchdogNoteRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    let state = st.daemon.add_watchdog_note(req).await;
    spawn_replicate_watchdog(Arc::clone(&st.daemon), state.clone());
    Json(state).into_response()
}

async fn upsert_watchdog_memory(
    State(st): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<WatchdogMemoryRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    let state = st.daemon.upsert_watchdog_memory(req).await;
    spawn_replicate_watchdog(Arc::clone(&st.daemon), state.clone());
    Json(state).into_response()
}

#[derive(serde::Serialize, serde::Deserialize)]
struct LocalSuspectsPayload {
    host: String,
    running: usize,
    suspects: Vec<WatchdogSuspect>,
}

async fn get_local_watchdog_suspects(State(st): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    let (running, suspects) = st.daemon.local_watchdog_suspects().await;
    Json(LocalSuspectsPayload {
        host: st.daemon.config.host.name.clone(),
        running,
        suspects,
    })
    .into_response()
}

async fn get_cluster_watchdog_check(State(st): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    let (local_running, mut all_suspects) = st.daemon.local_watchdog_suspects().await;
    let mut checked_hosts = vec![st.daemon.config.host.name.clone()];
    let mut total_running = local_running;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    for (name, pcfg) in &st.daemon.config.peers {
        let Some(ref direct) = pcfg.direct else {
            continue;
        };
        let base = direct.trim_end_matches('/');
        // Sync watchdog state first so we have latest notes/lease from peer
        let local_wd = st.daemon.watchdog_state().await;
        if let Ok(r) = client
            .post(format!("{base}/v1/watchdog/sync"))
            .bearer_auth(&st.daemon.token)
            .json(&local_wd)
            .send()
            .await
        {
            if r.status().is_success() {
                if let Ok(peer_wd) = r.json::<WatchdogState>().await {
                    st.daemon.merge_watchdog_state(&peer_wd).await;
                }
            }
        }
        if let Ok(r) = client
            .get(format!("{base}/v1/watchdog/suspects"))
            .bearer_auth(&st.daemon.token)
            .send()
            .await
        {
            if r.status().is_success() {
                if let Ok(payload) = r.json::<LocalSuspectsPayload>().await {
                    checked_hosts.push(name.clone());
                    total_running += payload.running;
                    all_suspects.extend(payload.suspects);
                }
            }
        }
    }

    let state = st.daemon.watchdog_state().await;
    Json(WatchdogCheckResponse {
        checked_hosts,
        total_running,
        suspects: all_suspects,
        state,
    })
    .into_response()
}

async fn pause_host(
    State(st): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<PauseRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    match st.daemon.set_paused(true, req.drain, req.reason).await {
        Ok(p) => Json(p).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, "pause_error", e.to_string()),
    }
}

async fn resume_host(State(st): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    match st.daemon.set_paused(false, false, None).await {
        Ok(p) => Json(p).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, "resume_error", e.to_string()),
    }
}

async fn forward_to_peer(
    st: &ApiState,
    host: &str,
    path: &str,
    body: serde_json::Value,
) -> Response {
    let Some(peer) = st.daemon.config.peers.get(host) else {
        return api_err(StatusCode::NOT_FOUND, "unknown_peer", format!("unknown peer '{host}'"));
    };
    let Some(ref direct) = peer.direct else {
        return api_err(StatusCode::BAD_REQUEST, "no_direct_url", format!("peer '{host}' has no direct URL"));
    };
    let url = format!("{}{}", direct.trim_end_matches('/'), path);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    match client
        .post(&url)
        .bearer_auth(&st.daemon.token)
        .json(&body)
        .send()
        .await
    {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::OK);
            let txt = resp.text().await.unwrap_or_default();
            (status, txt).into_response()
        }
        Err(e) => api_err(StatusCode::BAD_GATEWAY, "peer_unreachable", e.to_string()),
    }
}

async fn proxy_peer_cancel(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath((host, id)): AxumPath<(String, u64)>,
    Json(req): Json<CancelRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    if host == st.daemon.config.host.name {
        return match st.daemon.cancel_task(id, req.force, req.reason).await {
            Ok(t) => Json(t).into_response(),
            Err(e) => api_err(StatusCode::BAD_REQUEST, "cancel_error", e.to_string()),
        };
    }
    forward_to_peer(
        &st,
        &host,
        &format!("/v1/tasks/{id}/cancel"),
        serde_json::to_value(req).unwrap_or_default(),
    )
    .await
}

async fn proxy_peer_edit(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath((host, id)): AxumPath<(String, u64)>,
    Json(req): Json<EditTaskRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    if host == st.daemon.config.host.name {
        return match st.daemon.edit_task(id, req).await {
            Ok(t) => Json(t).into_response(),
            Err(e) => api_err(StatusCode::BAD_REQUEST, "edit_error", e.to_string()),
        };
    }
    forward_to_peer(
        &st,
        &host,
        &format!("/v1/tasks/{id}/edit"),
        serde_json::to_value(req).unwrap_or_default(),
    )
    .await
}

async fn proxy_peer_logs(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath((host, id)): AxumPath<(String, u64)>,
    Query(q): Query<LogParams>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    if host == st.daemon.config.host.name {
        return get_task_logs(State(st), headers, AxumPath(id), Query(q)).await;
    }
    let Some(peer) = st.daemon.config.peers.get(&host) else {
        return api_err(StatusCode::NOT_FOUND, "unknown_peer", format!("unknown peer '{host}'"));
    };
    let Some(ref direct) = peer.direct else {
        return api_err(StatusCode::BAD_REQUEST, "no_direct_url", format!("peer '{host}' has no direct URL"));
    };
    let tail_q = q.tail.map(|n| format!("?tail={n}")).unwrap_or_default();
    let url = format!("{}/v1/tasks/{id}/logs{tail_q}", direct.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    match client.get(&url).bearer_auth(&st.daemon.token).send().await {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::OK);
            let txt = resp.text().await.unwrap_or_default();
            (status, txt).into_response()
        }
        Err(e) => api_err(StatusCode::BAD_GATEWAY, "peer_unreachable", e.to_string()),
    }
}

async fn proxy_peer_reorder(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath(host): AxumPath<String>,
    Json(req): Json<ReorderQueueRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    if host == st.daemon.config.host.name {
        return match st.daemon.reorder_queue(&req.task_ids).await {
            Ok(t) => Json(t).into_response(),
            Err(e) => api_err(StatusCode::BAD_REQUEST, "reorder_error", e.to_string()),
        };
    }
    forward_to_peer(
        &st,
        &host,
        "/v1/queue/reorder",
        serde_json::to_value(req).unwrap_or_default(),
    )
    .await
}

async fn proxy_peer_pause(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath(host): AxumPath<String>,
    Json(req): Json<PauseRequest>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    if host == st.daemon.config.host.name {
        return match st.daemon.set_paused(true, req.drain, req.reason).await {
            Ok(p) => Json(p).into_response(),
            Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, "pause_error", e.to_string()),
        };
    }
    forward_to_peer(
        &st,
        &host,
        "/v1/host/pause",
        serde_json::to_value(req).unwrap_or_default(),
    )
    .await
}

async fn proxy_peer_resume(
    State(st): State<ApiState>,
    headers: HeaderMap,
    AxumPath(host): AxumPath<String>,
) -> Response {
    if let Err(r) = check_auth(&st, &headers) {
        return r;
    }
    if host == st.daemon.config.host.name {
        return match st.daemon.set_paused(false, false, None).await {
            Ok(p) => Json(p).into_response(),
            Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, "resume_error", e.to_string()),
        };
    }
    forward_to_peer(&st, &host, "/v1/host/resume", serde_json::json!({})).await
}

/// Serve local Unix socket for `atock` foreground `ClientExec` handshake & heartbeats.
pub async fn serve_unix_exec(daemon: Arc<DaemonState>, socket_path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if socket_path.exists() {
        let _ = std::fs::remove_file(socket_path);
    }
    let listener = UnixListener::bind(socket_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600));
    }

    loop {
        let (stream, _) = listener.accept().await?;
        let d = Arc::clone(&daemon);
        tokio::spawn(async move {
            handle_exec_client(d, stream).await;
        });
    }
}

async fn handle_exec_client(daemon: Arc<DaemonState>, stream: UnixStream) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let (tx, mut rx) = mpsc::unbounded_channel::<DaemonExecMsg>();

    // Writer task forwards DaemonExecMsg -> NDJSON lines on socket
    let writer_handle = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let Ok(mut line) = serde_json::to_string(&msg) else {
                continue;
            };
            line.push('\n');
            if write_half.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            let _ = write_half.flush().await;
        }
    });

    let mut line = String::new();
    let mut owned_task_id: Option<u64> = None;
    let mut finished_cleanly = false;

    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<ClientExecMsg>(trimmed) {
                    Ok(ClientExecMsg::Enqueue { spec }) => {
                        match daemon.enqueue_client_exec(spec, tx.clone()).await {
                            Ok((tid, _)) => owned_task_id = Some(tid),
                            Err(e) => {
                                let _ = tx.send(DaemonExecMsg::Error {
                                    code: "enqueue_failed".to_string(),
                                    message: e.to_string(),
                                });
                                break;
                            }
                        }
                    }
                    Ok(ClientExecMsg::Started {
                        task_id,
                        child_pid,
                        child_pgid,
                        child_start_time,
                    }) => {
                        daemon
                            .mark_client_started(task_id, child_pid, child_pgid, child_start_time)
                            .await;
                    }
                    Ok(ClientExecMsg::Heartbeat { task_id, .. }) => {
                        daemon.record_heartbeat(task_id).await;
                    }
                    Ok(ClientExecMsg::Finished { task_id, exit_code }) => {
                        finished_cleanly = true;
                        daemon.mark_finished(task_id, exit_code, None).await;
                        break;
                    }
                    Ok(ClientExecMsg::CancelSelf { task_id }) => {
                        finished_cleanly = true;
                        let _ = daemon
                            .cancel_task(task_id, false, Some("cancelled by caller (SIGINT)".to_string()))
                            .await;
                        break;
                    }
                    Err(e) => {
                        let _ = tx.send(DaemonExecMsg::Error {
                            code: "bad_request".to_string(),
                            message: e.to_string(),
                        });
                        break;
                    }
                }
            }
        }
    }

    drop(tx);
    let _ = writer_handle.await;

    if !finished_cleanly {
        if let Some(tid) = owned_task_id {
            daemon.handle_client_disconnect(tid).await;
        }
    }
}
