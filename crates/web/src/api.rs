//! JSON API. Every route except login requires a session cookie, which is the
//! agent-issued token; the agent decides what that session may do.
//!
//! CSRF: the cookie is SameSite=Strict, and every state-changing request must
//! carry `X-SM-Request: 1` (a custom header browsers won't send cross-origin
//! without a CORS preflight, which we never approve) and a same-origin Origin.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, FromRequestParts, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header, request::Parts};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use proto::{ContainerOp, ErrorCode, GrowKind, WatchtowerSettings, MemberOp, NfsExport, RaidAction, ShareFile, SmbShare, Request, Response as AgentResp, SessionInfo, SmartTestKind, UnitAction};
use serde::Deserialize;
use serde_json::json;

use crate::App;

const COOKIE: &str = "sm_session";

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/reauth", post(reauth))
        .route("/api/me", get(me))
        .route("/api/system", get(system))
        .route("/api/metrics/history", get(history))
        .route("/api/live", get(live))
        .route("/api/services", get(services))
        .route("/api/services/reset-failed", post(reset_all_failed))
        .route("/api/services/{unit}/journal", get(journal))
        .route("/api/services/{unit}/{action}", post(unit_action))
        .route("/api/raid", get(raid))
        .route("/api/disks", get(disks))
        .route("/api/disks/{disk}/history", get(disk_history))
        .route("/api/disks/{disk}/test/{kind}", post(disk_test))
        .route("/api/raid/stability", get(raid_stability))
        .route("/api/raid/{array}/candidates", get(raid_candidates))
        .route("/api/raid/{array}/members/{device}/{op}", post(raid_member))
        .route("/api/raid/{array}/{action}", post(raid_action))
        .route("/api/disks/{disk}/fix-timeouts", post(fix_timeouts))
        .route("/api/shares", get(shares))
        .route("/api/shares/smb", post(save_smb))
        .route("/api/shares/smb/delete", post(delete_smb))
        .route("/api/shares/nfs", post(save_nfs))
        .route("/api/shares/nfs/delete", post(delete_nfs))
        .route("/api/shares/{file}/backups", get(share_backups))
        .route("/api/shares/{file}/backups/{id}/restore", post(restore_share_backup))
        .route("/api/dirs", get(list_dirs))
        .route("/api/raid/create", post(create_raid))
        .route("/api/raid/{array}/grow/{kind}", post(grow_raid))
        .route("/api/raid/{array}/stop-array", post(stop_raid))
        .route("/api/disks/{disk}/wipe", post(wipe_disk))
        .route("/api/volumes", get(volumes))
        .route("/api/volumes/{device}/mkfs", post(make_fs))
        .route("/api/volumes/{device}/mount", post(mount))
        .route("/api/volumes/{device}/expand", post(expand_fs))
        .route("/api/unmount", post(unmount))
        .route("/api/users", get(users))
        .route("/api/users/create", post(user_create))
        .route("/api/users/{name}", post(user_update))
        .route("/api/users/{name}/password", post(user_password))
        .route("/api/users/{name}/enabled", post(user_enabled))
        .route("/api/users/{name}/delete", post(user_delete))
        .route("/api/users/{name}/samba", post(user_samba))
        .route("/api/groups/create", post(group_create))
        .route("/api/groups/{name}/delete", post(group_delete))
        .route("/api/groups/{name}/members", post(group_members))
        .route("/api/software", get(software))
        .route("/api/self-update", get(self_update))
        .route("/api/self-update/install", post(self_update_install))
        .route("/api/software/apt/refresh", post(apt_refresh))
        .route("/api/software/apt/upgrade", post(apt_upgrade))
        .route("/api/software/apt/autoremove", post(apt_autoremove))
        .route("/api/system/reboot", post(reboot))
        .route("/api/docker", get(docker))
        .route("/api/podman", get(podman))
        .route("/api/security", get(security))
        .route("/api/security/fail2ban/setup", post(f2b_setup))
        .route("/api/security/fail2ban/ban", post(f2b_ban))
        .route("/api/security/fail2ban/unban", post(f2b_unban))
        .route("/api/security/fail2ban/jail", post(f2b_jail))
        .route("/api/security/fail2ban/ignore", post(f2b_ignore))
        .route("/api/ui/layout", get(ui_layout).post(set_ui_layout))
        .route("/api/wireguard", get(wireguard))
        .route("/api/wireguard/install", post(wg_install))
        .route("/api/wireguard/create", post(wg_create))
        .route("/api/wireguard/settings", post(wg_settings))
        .route("/api/wireguard/action", post(wg_action))
        .route("/api/wireguard/peer/add", post(wg_add_peer))
        .route("/api/wireguard/peer/remove", post(wg_remove_peer))
        .route("/api/wireguard/peer/config", post(wg_peer_config))
        .route("/api/wireguard/import", post(wg_import))
        .route("/api/wireguard/add-v6", post(wg_add_v6))
        .route("/api/wireguard/peer/rotate", post(wg_rotate_peer))
        .route("/api/wireguard/rotate", post(wg_rotate_server))
        .route("/api/podman/auto-update", post(podman_auto_update))
        .route("/api/docker/setup", post(docker_setup))
        .route("/api/docker/create", post(docker_create))
        .route("/api/docker/check-updates", post(docker_check_updates))
        .route("/api/docker/containers/{id}", get(container_detail))
        .route("/api/docker/containers/{id}/logs", get(container_logs))
        .route("/api/docker/containers/{id}/auto-update", post(container_auto_update))
        .route("/api/docker/containers/{id}/terminal", get(terminal_ws))
        .route("/api/elevate", post(elevate))
        .route("/api/docker/containers/{id}/{op}", post(container_op))
        .route("/api/docker/images", get(docker_images))
        .route("/api/docker/images/prune", post(docker_prune_images))
        .route("/api/docker/images/{id}/remove", post(docker_remove_image))
        .route("/api/docker/volumes", get(docker_volumes))
        .route("/api/docker/volumes/prune", post(docker_prune_volumes))
        .route("/api/docker/volumes/{name}/remove", post(docker_remove_volume))
        .route("/api/docker/watchtower", post(watchtower_configure))
        .route("/api/docker/watchtower/setup", post(watchtower_setup))
        .route("/api/docker/watchtower/run", post(watchtower_run))
        .route("/api/vms", get(vms))
        .route("/api/vms/images", get(vm_images))
        .route("/api/vms/setup", post(vm_setup))
        .route("/api/vms/create", post(vm_create))
        .route("/api/vms/{name}/action", post(vm_action))
        .route("/api/vms/{name}/delete", post(vm_delete))
        .route("/api/vms/{name}/snapshot", post(vm_snapshot))
        .route("/api/vms/{name}/limits", post(vm_limits))
        .route("/api/vms/{name}/dismiss", post(vm_dismiss))
        .route("/api/vms/{name}/terminal", get(vm_terminal_ws))
        .route("/api/terminal", get(host_terminal_ws))
        .route("/api/jobs/output", get(job_output_ws))
        .route("/api/files/places", get(fs_places))
        .route("/api/files/list", get(fs_list))
        .route("/api/files/stat", get(fs_stat))
        .route("/api/files/mkdir", post(fs_mkdir))
        .route("/api/files/new-file", post(fs_new_file))
        .route("/api/files/rename", post(fs_rename))
        .route("/api/files/delete", post(fs_delete))
        .route("/api/files/attrs", post(fs_attrs))
        .route("/api/files/transfer", post(fs_transfer))
        .route("/api/files/access", post(fs_access))
        .route("/api/files/jobs", get(fs_jobs))
        .route("/api/files/jobs/{id}/resolve", post(fs_resolve))
        .route("/api/files/jobs/{id}/{action}", post(fs_job_control))
        .route("/api/files/partial", get(fs_partial))
        .route("/api/files/download", get(fs_download))
        .route("/api/files/zip", get(fs_zip))
        .route("/api/files/upload", post(fs_upload).layer(axum::extract::DefaultBodyLimit::disable()))
        .route("/api/processes", get(processes))
        .route("/api/iceroot", get(ice_overview))
        .route("/api/iceroot/tools", post(ice_tools))
        .route("/api/iceroot/job", post(ice_job))
        .route("/api/iceroot/tbw/settings", post(ice_tbw_settings))
        .route("/api/iceroot/tbw/phrase", post(ice_tbw_phrase))
        .route("/api/iceroot/cancel", post(ice_cancel))
        .route("/api/iceroot/dismiss", post(ice_dismiss))
        .route("/api/iceroot/logs", get(ice_logs))
        .route("/api/mainsail", get(ms_overview))
        .route("/api/mainsail/job", post(ms_job))
        .route("/api/mainsail/secret", post(ms_secret))
        .route("/api/mainsail/validator", post(ms_validator))
        .route("/api/mainsail/tbw/settings", post(ms_tbw_settings))
        .route("/api/mainsail/tbw/phrase", post(ms_tbw_phrase))
        .route("/api/mainsail/logs", get(ms_logs))
        .route("/api/mainsail/cancel", post(ms_cancel))
        .route("/api/mainsail/dismiss", post(ms_dismiss))
        .route("/api/ark", get(ark_overview))
        .route("/api/ark/job", post(ark_job))
        .route("/api/ark/secret", post(ark_secret))
        .route("/api/ark/validator", post(ark_validator))
        .route("/api/ark/logs", get(ark_logs))
        .route("/api/ark/cancel", post(ark_cancel))
        .route("/api/ark/dismiss", post(ark_dismiss))
        .route("/api/processes/{pid}", get(process_detail))
        .route("/api/processes/{pid}/signal", post(process_signal))
        .route("/api/processes/unit/signal", post(unit_signal))
        .route("/api/processes/{pid}/nice", post(process_nice))
        .with_state(app)
}

// ---------- errors ----------

pub struct ApiError(StatusCode, ErrorCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "code": self.1, "message": self.2 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!("{e:#}");
        ApiError(StatusCode::BAD_GATEWAY, ErrorCode::Internal, "management agent unavailable".into())
    }
}

fn agent_error(code: ErrorCode, message: String) -> ApiError {
    let status = match code {
        ErrorCode::Unauthenticated => StatusCode::UNAUTHORIZED,
        ErrorCode::Forbidden | ErrorCode::ReauthRequired => StatusCode::FORBIDDEN,
        ErrorCode::Invalid => StatusCode::BAD_REQUEST,
        ErrorCode::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError(status, code, message)
}

type ApiResult<T> = Result<T, ApiError>;

async fn call(app: &App, req: Request) -> ApiResult<AgentResp> {
    match proto::framing::call(&app.agent_socket, &req).await? {
        AgentResp::Error { code, message } => Err(agent_error(code, message)),
        other => Ok(other),
    }
}

fn unexpected() -> ApiError {
    ApiError(StatusCode::BAD_GATEWAY, ErrorCode::Internal, "unexpected agent response".into())
}

// ---------- session extractor ----------

/// A valid session (checked with the agent) plus the CSRF checks for writes.
pub struct Authed(pub SessionInfo);

impl FromRequestParts<Arc<App>> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> ApiResult<Self> {
        if parts.method != Method::GET {
            csrf_check(&parts.headers, &parts.uri)?;
        }
        let token = cookie(&parts.headers).ok_or_else(|| {
            ApiError(StatusCode::UNAUTHORIZED, ErrorCode::Unauthenticated, "not logged in".into())
        })?;
        match call(app, Request::Session { session: token }).await? {
            AgentResp::Session(s) => Ok(Authed(s)),
            _ => Err(unexpected()),
        }
    }
}

fn cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| kv.trim().strip_prefix(&format!("{COOKIE}=")).map(str::to_string))
        .filter(|t| t.len() == 64 && t.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The host the browser addressed. HTTP/1.1 sends a `Host` header; HTTP/2 (what browsers
/// use over TLS) sends `:authority` instead, which hyper exposes as the URI's authority.
fn request_host<'a>(headers: &'a HeaderMap, uri: &'a Uri) -> Option<&'a str> {
    headers.get(header::HOST).and_then(|h| h.to_str().ok()).or_else(|| uri.authority().map(|a| a.as_str()))
}

fn same_origin(headers: &HeaderMap, uri: &Uri) -> bool {
    match (headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()), request_host(headers, uri)) {
        (None, _) => true, // non-browser clients
        (Some(origin), Some(host)) => origin.split_once("://").is_some_and(|(_, h)| h == host),
        _ => false,
    }
}

fn csrf_check(headers: &HeaderMap, uri: &Uri) -> ApiResult<()> {
    let marked = headers.get("x-sm-request").is_some_and(|v| v == "1");
    if marked && same_origin(headers, uri) {
        Ok(())
    } else {
        Err(ApiError(StatusCode::FORBIDDEN, ErrorCode::Forbidden, "cross-site request blocked".into()))
    }
}

fn set_cookie(app: &App, token: &str, max_age: u64) -> String {
    let secure = if app.secure_cookies { "; Secure" } else { "" };
    format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}")
}

// ---------- auth ----------

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

async fn login(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> ApiResult<Response> {
    csrf_check(&headers, &uri)?;
    let req = Request::Login {
        username: body.username.trim().to_string(),
        password: body.password,
        remote_addr: Some(addr.ip().to_canonical().to_string()),
    };
    match call(&app, req).await? {
        AgentResp::Session(s) => {
            let cookie = set_cookie(&app, &s.token, 12 * 3600);
            Ok(([(header::SET_COOKIE, cookie)], Json(public(&s))).into_response())
        }
        _ => Err(unexpected()),
    }
}

async fn logout(State(app): State<Arc<App>>, uri: Uri, headers: HeaderMap) -> ApiResult<Response> {
    csrf_check(&headers, &uri)?;
    if let Some(token) = cookie(&headers) {
        let _ = call(&app, Request::Logout { session: token }).await;
    }
    Ok(([(header::SET_COOKIE, set_cookie(&app, "", 0))], StatusCode::NO_CONTENT).into_response())
}

#[derive(Deserialize)]
struct ReauthBody {
    password: String,
}

async fn reauth(
    State(app): State<Arc<App>>,
    Authed(s): Authed,
    Json(body): Json<ReauthBody>,
) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Reauth { session: s.token, password: body.password }).await? {
        AgentResp::Session(s) => Ok(Json(public(&s))),
        _ => Err(unexpected()),
    }
}

/// Session info for the browser, without the token (it lives only in the HttpOnly cookie).
fn public(s: &SessionInfo) -> serde_json::Value {
    json!({ "username": s.username, "role": s.role, "elevated_secs": s.elevated_secs })
}

async fn me(Authed(s): Authed) -> Json<serde_json::Value> {
    Json(public(&s))
}

// ---------- metrics ----------

async fn system(State(app): State<Arc<App>>, _a: Authed) -> Json<serde_json::Value> {
    Json(json!(app.metrics.info))
}

async fn history(State(app): State<Arc<App>>, _a: Authed) -> Json<serde_json::Value> {
    Json(json!(app.metrics.history()))
}

/// Live snapshot stream (every 2 s) over WebSocket.
async fn live(
    State(app): State<Arc<App>>,
    uri: Uri,
    headers: HeaderMap,
    _a: Authed,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    // Browsers send cookies on cross-site WebSocket handshakes; Origin is the defense.
    if !same_origin(&headers, &uri) {
        return Err(ApiError(StatusCode::FORBIDDEN, ErrorCode::Forbidden, "bad origin".into()));
    }
    Ok(ws.on_upgrade(move |socket| stream(app, socket)))
}

async fn stream(app: Arc<App>, mut socket: WebSocket) {
    let mut rx = app.metrics.latest.clone();
    let mut keepalive = tokio::time::interval(Duration::from_secs(30));
    loop {
        tokio::select! {
            changed = rx.changed() => {
                if changed.is_err() { break; }
                let snap = rx.borrow_and_update().clone();
                let Ok(text) = serde_json::to_string(&*snap) else { break };
                if socket.send(Message::Text(text.into())).await.is_err() { break; }
            }
            _ = keepalive.tick() => {
                if socket.send(Message::Ping(Default::default())).await.is_err() { break; }
            }
            msg = socket.recv() => {
                if !matches!(msg, Some(Ok(_))) { break; }
            }
        }
    }
}

// ---------- systemd ----------

async fn services(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::ListUnits { session: s.token }).await? {
        AgentResp::Units { units } => Ok(Json(json!(units))),
        _ => Err(unexpected()),
    }
}

async fn unit_action(
    State(app): State<Arc<App>>,
    Authed(s): Authed,
    Path((unit, action)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let action = match action.as_str() {
        "start" => UnitAction::Start,
        "stop" => UnitAction::Stop,
        "restart" => UnitAction::Restart,
        "reload" => UnitAction::Reload,
        "enable" => UnitAction::Enable,
        "disable" => UnitAction::Disable,
        "reset-failed" => UnitAction::ResetFailed,
        _ => return Err(ApiError(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "unknown action".into())),
    };
    call(&app, Request::UnitAction { session: s.token, unit, action }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reset_all_failed(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<StatusCode> {
    call(&app, Request::ResetAllFailed { session: s.token }).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct JournalQuery {
    lines: Option<u32>,
}

async fn journal(
    State(app): State<Arc<App>>,
    Authed(s): Authed,
    Path(unit): Path<String>,
    Query(q): Query<JournalQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let req = Request::Journal { session: s.token, unit: Some(unit), lines: q.lines.unwrap_or(200) };
    match call(&app, req).await? {
        AgentResp::Journal { lines } => Ok(Json(json!(lines))),
        _ => Err(unexpected()),
    }
}

// ---------- storage ----------

async fn raid(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::RaidStatus { session: s.token }).await? {
        AgentResp::Raid { arrays } => Ok(Json(json!(arrays))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct DisksQuery {
    refresh: Option<bool>,
}

async fn disks(
    State(app): State<Arc<App>>,
    Authed(s): Authed,
    Query(q): Query<DisksQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Disks { session: s.token, refresh: q.refresh.unwrap_or(false) }).await? {
        AgentResp::Disks { disks } => Ok(Json(json!(disks))),
        _ => Err(unexpected()),
    }
}

async fn disk_history(
    State(app): State<Arc<App>>,
    Authed(s): Authed,
    Path(disk): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::DiskHistory { session: s.token, disk }).await? {
        AgentResp::DiskHistory { samples } => Ok(Json(json!(samples))),
        _ => Err(unexpected()),
    }
}

async fn raid_action(
    State(app): State<Arc<App>>,
    Authed(s): Authed,
    Path((array, action)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let action = match action.as_str() {
        "check" => RaidAction::Check,
        "repair" => RaidAction::Repair,
        "stop" => RaidAction::Stop,
        _ => return Err(ApiError(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "unknown action".into())),
    };
    call(&app, Request::RaidAction { session: s.token, array, action }).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct MemberQuery {
    with: Option<String>,
}

async fn raid_member(
    State(app): State<Arc<App>>,
    Authed(s): Authed,
    Path((array, device, op)): Path<(String, String, String)>,
    Query(q): Query<MemberQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let member_op = match op.as_str() {
        "fail" => MemberOp::Fail,
        "remove" => MemberOp::Remove,
        "re-add" => MemberOp::ReAdd,
        "add" => MemberOp::Add,
        "replace" => MemberOp::Replace,
        _ => return Err(ApiError(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "unknown operation".into())),
    };
    match call(&app, Request::RaidMember { session: s.token, array, device, member_op, with: q.with }).await? {
        AgentResp::Done { message } => Ok(Json(json!({ "message": message }))),
        _ => Err(unexpected()),
    }
}

async fn raid_candidates(
    State(app): State<Arc<App>>,
    Authed(s): Authed,
    Path(array): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::RaidCandidates { session: s.token, array }).await? {
        AgentResp::RaidCandidates { candidates } => Ok(Json(json!(candidates))),
        _ => Err(unexpected()),
    }
}

async fn raid_stability(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::RaidStability { session: s.token }).await? {
        AgentResp::RaidStability { disks } => Ok(Json(json!(disks))),
        _ => Err(unexpected()),
    }
}

async fn fix_timeouts(
    State(app): State<Arc<App>>,
    Authed(s): Authed,
    Path(disk): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::FixTimeouts { session: s.token, disk }).await? {
        AgentResp::Done { message } => Ok(Json(json!({ "message": message }))),
        _ => Err(unexpected()),
    }
}

// ---------- shares ----------

async fn done(app: &App, req: Request) -> ApiResult<Json<serde_json::Value>> {
    match call(app, req).await? {
        AgentResp::Done { message } => Ok(Json(json!({ "message": message }))),
        _ => Err(unexpected()),
    }
}

async fn shares(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Shares { session: s.token }).await? {
        AgentResp::Shares(info) => Ok(Json(json!(info))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct SaveSmb {
    etag: String,
    original: Option<String>,
    share: SmbShare,
}

async fn save_smb(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<SaveSmb>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SaveSmbShare { session: s.token, etag: b.etag, original: b.original, share: b.share }).await
}

#[derive(Deserialize)]
struct DeleteSmb {
    etag: String,
    name: String,
}

async fn delete_smb(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<DeleteSmb>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::DeleteSmbShare { session: s.token, etag: b.etag, name: b.name }).await
}

#[derive(Deserialize)]
struct SaveNfs {
    etag: String,
    original: Option<String>,
    export: NfsExport,
}

async fn save_nfs(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<SaveNfs>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SaveNfsExport { session: s.token, etag: b.etag, original: b.original, export: b.export }).await
}

#[derive(Deserialize)]
struct DeleteNfs {
    etag: String,
    path: String,
}

async fn delete_nfs(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<DeleteNfs>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::DeleteNfsExport { session: s.token, etag: b.etag, path: b.path }).await
}

fn share_file(f: &str) -> ApiResult<ShareFile> {
    match f {
        "smb" => Ok(ShareFile::Samba),
        "nfs" => Ok(ShareFile::Exports),
        "fstab" => Ok(ShareFile::Fstab),
        _ => Err(ApiError(StatusCode::NOT_FOUND, ErrorCode::Invalid, "unknown file".into())),
    }
}

async fn share_backups(State(app): State<Arc<App>>, Authed(s): Authed, Path(file): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::ShareBackups { session: s.token, file: share_file(&file)? }).await? {
        AgentResp::ShareBackups { backups } => Ok(Json(json!(backups))),
        _ => Err(unexpected()),
    }
}

async fn restore_share_backup(
    State(app): State<Arc<App>>,
    Authed(s): Authed,
    Path((file, id)): Path<(String, String)>,
) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::RestoreShareBackup { session: s.token, file: share_file(&file)?, id }).await
}

#[derive(Deserialize)]
struct DirsQuery {
    path: String,
}

async fn list_dirs(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<DirsQuery>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::ListDirs { session: s.token, path: q.path }).await? {
        AgentResp::Dirs { path, dirs } => Ok(Json(json!({ "path": path, "dirs": dirs }))),
        _ => Err(unexpected()),
    }
}

// ---------- arrays and volumes ----------

#[derive(Deserialize)]
struct CreateRaid {
    level: String,
    disks: Vec<String>,
    name: String,
}

async fn create_raid(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<CreateRaid>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::CreateRaid { session: s.token, level: b.level, disks: b.disks, name: b.name }).await
}

async fn grow_raid(State(app): State<Arc<App>>, Authed(s): Authed, Path((array, kind)): Path<(String, String)>) -> ApiResult<Json<serde_json::Value>> {
    let kind = match kind.as_str() {
        "spares" => GrowKind::AddSpares,
        "size" => GrowKind::MaxSize,
        _ => return Err(ApiError(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "unknown grow".into())),
    };
    done(&app, Request::GrowRaid { session: s.token, array, kind }).await
}

async fn stop_raid(State(app): State<Arc<App>>, Authed(s): Authed, Path(array): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::StopRaid { session: s.token, array }).await
}

#[derive(Deserialize)]
struct Wipe {
    confirm: String,
}

async fn wipe_disk(State(app): State<Arc<App>>, Authed(s): Authed, Path(disk): Path<String>, Json(b): Json<Wipe>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::WipeDisk { session: s.token, disk, confirm: b.confirm }).await
}

async fn volumes(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Volumes { session: s.token }).await? {
        AgentResp::Volumes { volumes, fstab_etag } => Ok(Json(json!({ "volumes": volumes, "fstab_etag": fstab_etag }))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct MakeFs {
    fstype: String,
    label: String,
}

async fn make_fs(State(app): State<Arc<App>>, Authed(s): Authed, Path(device): Path<String>, Json(b): Json<MakeFs>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::MakeFs { session: s.token, device, fstype: b.fstype, label: b.label }).await
}

#[derive(Deserialize)]
struct MountBody {
    etag: String,
    mountpoint: String,
    options: String,
}

async fn mount(State(app): State<Arc<App>>, Authed(s): Authed, Path(device): Path<String>, Json(b): Json<MountBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::Mount { session: s.token, etag: b.etag, device, mountpoint: b.mountpoint, options: b.options }).await
}

async fn expand_fs(State(app): State<Arc<App>>, Authed(s): Authed, Path(device): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::ExpandFs { session: s.token, device }).await
}

#[derive(Deserialize)]
struct UnmountBody {
    etag: String,
    mountpoint: String,
    remove_entry: bool,
}

async fn unmount(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<UnmountBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::Unmount { session: s.token, etag: b.etag, mountpoint: b.mountpoint, remove_entry: b.remove_entry }).await
}

async fn disk_test(
    State(app): State<Arc<App>>,
    Authed(s): Authed,
    Path((disk, kind)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let kind = match kind.as_str() {
        "short" => SmartTestKind::Short,
        "long" => SmartTestKind::Long,
        "abort" => SmartTestKind::Abort,
        _ => return Err(ApiError(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "unknown test".into())),
    };
    call(&app, Request::SmartTest { session: s.token, disk, kind }).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(*k, v.parse().unwrap());
        }
        m
    }

    #[test]
    fn origin_http1_host_header() {
        let uri: Uri = "/api/login".parse().unwrap();
        assert!(same_origin(&h(&[("host", "nas:9443"), ("origin", "https://nas:9443")]), &uri));
        assert!(!same_origin(&h(&[("host", "nas:9443"), ("origin", "https://evil.example")]), &uri));
    }

    #[test]
    fn origin_http2_authority() {
        // HTTP/2: no Host header, the authority is in the URI.
        let uri: Uri = "https://nas:9443/api/login".parse().unwrap();
        assert!(same_origin(&h(&[("origin", "https://nas:9443")]), &uri));
        assert!(!same_origin(&h(&[("origin", "https://evil.example")]), &uri));
    }

    #[test]
    fn csrf_needs_marker() {
        let uri: Uri = "/api/login".parse().unwrap();
        assert!(csrf_check(&h(&[("host", "nas"), ("origin", "https://nas")]), &uri).is_err());
        assert!(csrf_check(&h(&[("host", "nas"), ("origin", "https://nas"), ("x-sm-request", "1")]), &uri).is_ok());
    }
}

// ---------------- Software ----------------

async fn software(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Software { session: s.token }).await? {
        AgentResp::Software(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct SelfUpdateQuery {
    /// Check GitHub now: "1" or "true" (a plain bool here refused "1" with a 400, so Check
    /// again kept showing the last background check).
    #[serde(default)]
    check: Option<String>,
}

async fn self_update(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<SelfUpdateQuery>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::SelfUpdate { session: s.token, check: matches!(q.check.as_deref(), Some("1" | "true")) }).await? {
        AgentResp::SelfUpdate(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct TagBody {
    tag: String,
}

async fn self_update_install(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<TagBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SelfUpdateInstall { session: s.token, tag: b.tag }).await
}

async fn apt_refresh(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::AptRefresh { session: s.token }).await
}

#[derive(Deserialize)]
struct PackagesBody {
    #[serde(default)]
    packages: Vec<String>,
}

async fn apt_upgrade(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<PackagesBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::AptUpgrade { session: s.token, packages: b.packages }).await
}

async fn apt_autoremove(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::AptAutoremove { session: s.token }).await
}

async fn reboot(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::Reboot { session: s.token }).await
}

// ---------------- Users and groups ----------------

async fn users(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Users { session: s.token }).await? {
        AgentResp::Users(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

async fn user_create(State(app): State<Arc<App>>, Authed(s): Authed, Json(user): Json<proto::NewUser>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::CreateUser { session: s.token, user }).await
}

#[derive(Deserialize)]
struct UserUpdate {
    #[serde(default)]
    full_name: String,
    login: bool,
    #[serde(default)]
    groups: Vec<String>,
}

async fn user_update(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>, Json(b): Json<UserUpdate>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::UpdateUser { session: s.token, name, full_name: b.full_name, login: b.login, groups: b.groups }).await
}

#[derive(Deserialize)]
struct PasswordBody {
    password: proto::Secret,
    #[serde(default)]
    unix: bool,
    #[serde(default)]
    samba: bool,
}

async fn user_password(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>, Json(b): Json<PasswordBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SetPassword { session: s.token, name, password: b.password, unix: b.unix, samba: b.samba }).await
}

#[derive(Deserialize)]
struct EnabledBody {
    enabled: bool,
}

async fn user_enabled(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>, Json(b): Json<EnabledBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SetUserEnabled { session: s.token, name, enabled: b.enabled }).await
}

#[derive(Deserialize)]
struct DeleteUserBody {
    #[serde(default)]
    remove_home: bool,
}

async fn user_delete(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>, Json(b): Json<DeleteUserBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::DeleteUser { session: s.token, name, remove_home: b.remove_home }).await
}

#[derive(Deserialize)]
struct SambaBody {
    enabled: bool,
    #[serde(default)]
    password: Option<proto::Secret>,
}

async fn user_samba(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>, Json(b): Json<SambaBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SetSambaUser { session: s.token, name, enabled: b.enabled, password: b.password }).await
}

#[derive(Deserialize)]
struct NameBody {
    name: String,
}

async fn group_create(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<NameBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::CreateGroup { session: s.token, name: b.name }).await
}

async fn group_delete(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::DeleteGroup { session: s.token, name }).await
}

#[derive(Deserialize)]
struct MembersBody {
    members: Vec<String>,
}

async fn group_members(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>, Json(b): Json<MembersBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SetGroupMembers { session: s.token, name, members: b.members }).await
}

// ---------------- Docker ----------------

async fn docker(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Docker { session: s.token }).await? {
        AgentResp::Docker(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct SecurityQuery {
    hours: Option<u32>,
}

async fn security(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<SecurityQuery>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Security { session: s.token, hours: q.hours.unwrap_or(24) }).await? {
        AgentResp::Security(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

async fn f2b_setup(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::Fail2banSetup { session: s.token }).await
}

#[derive(Deserialize)]
struct BanBody {
    #[serde(default)]
    jail: String,
    ip: String,
}

async fn f2b_ban(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<BanBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::Fail2banBan { session: s.token, jail: b.jail, ip: b.ip }).await
}

async fn f2b_unban(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<BanBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::Fail2banUnban { session: s.token, jail: b.jail, ip: b.ip }).await
}

async fn f2b_jail(State(app): State<Arc<App>>, Authed(s): Authed, Json(jail): Json<proto::JailSettings>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::Fail2banJail { session: s.token, jail }).await
}

#[derive(Deserialize)]
struct IgnoreBody {
    ips: Vec<String>,
}

async fn f2b_ignore(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<IgnoreBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::Fail2banIgnore { session: s.token, ips: b.ips }).await
}

async fn ui_layout(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::UiLayout { session: s.token }).await? {
        AgentResp::UiLayout(l) => Ok(Json(json!(l))),
        _ => Err(unexpected()),
    }
}

async fn set_ui_layout(State(app): State<Arc<App>>, Authed(s): Authed, Json(layout): Json<proto::UiLayout>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SetUiLayout { session: s.token, layout }).await
}

async fn wireguard(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::WireGuard { session: s.token }).await? {
        AgentResp::WireGuard(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

async fn wg_install(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::WgInstall { session: s.token }).await
}

async fn wg_create(State(app): State<Arc<App>>, Authed(s): Authed, Json(spec): Json<proto::WgNewTunnel>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::WgCreate { session: s.token, spec }).await
}

#[derive(Deserialize)]
struct WgSettingsBody {
    iface: String,
    settings: proto::WgTunnelSettings,
}

async fn wg_settings(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<WgSettingsBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::WgSettings { session: s.token, iface: b.iface, settings: b.settings }).await
}

#[derive(Deserialize)]
struct WgActionBody {
    iface: String,
    action: String,
}

async fn wg_action(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<WgActionBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::WgAction { session: s.token, iface: b.iface, action: b.action }).await
}

#[derive(Deserialize)]
struct WgAddPeerBody {
    iface: String,
    name: String,
    #[serde(default)]
    full_tunnel: bool,
}

async fn wg_add_peer(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<WgAddPeerBody>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::WgAddPeer { session: s.token, iface: b.iface, name: b.name, full_tunnel: b.full_tunnel }).await? {
        AgentResp::WgClient(c) => Ok(Json(json!(c))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct WgPeerBody {
    iface: String,
    public_key: String,
}

async fn wg_remove_peer(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<WgPeerBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::WgRemovePeer { session: s.token, iface: b.iface, public_key: b.public_key }).await
}

async fn wg_peer_config(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<WgPeerBody>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::WgPeerConfig { session: s.token, iface: b.iface, public_key: b.public_key }).await? {
        AgentResp::WgClient(c) => Ok(Json(json!(c))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct WgImportBody {
    iface: String,
    dir: String,
}

async fn wg_import(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<WgImportBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::WgImport { session: s.token, iface: b.iface, dir: b.dir }).await
}

#[derive(Deserialize)]
struct WgIfaceBody {
    iface: String,
}

async fn wg_add_v6(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<WgIfaceBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::WgAddV6 { session: s.token, iface: b.iface }).await
}

async fn wg_rotate_peer(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<WgPeerBody>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::WgRotatePeer { session: s.token, iface: b.iface, public_key: b.public_key }).await? {
        AgentResp::WgClient(c) => Ok(Json(json!(c))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct WgRotateBody {
    iface: String,
    #[serde(default)]
    clients: bool,
}

async fn wg_rotate_server(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<WgRotateBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::WgRotateServer { session: s.token, iface: b.iface, clients: b.clients }).await
}

async fn podman(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Podman { session: s.token }).await? {
        AgentResp::Podman(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct PodmanTimerBody {
    engine: String,
    action: String,
}

async fn podman_auto_update(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<PodmanTimerBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::PodmanAutoUpdate { session: s.token, engine: b.engine, action: b.action }).await
}

/// `?engine=podman` / `?engine=podman:<user>` for a Podman; none for Docker.
#[derive(Deserialize, Default)]
struct EngineQuery {
    #[serde(default)]
    engine: String,
}

async fn docker_setup(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SetupDocker { session: s.token }).await
}

async fn docker_create(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<EngineQuery>, Json(spec): Json<proto::NewContainer>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::CreateContainer { session: s.token, spec, engine: q.engine }).await
}

async fn docker_check_updates(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::CheckUpdates { session: s.token }).await
}

async fn container_detail(State(app): State<Arc<App>>, Authed(s): Authed, Path(id): Path<String>, Query(q): Query<EngineQuery>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::ContainerDetail { session: s.token, id, engine: q.engine }).await? {
        AgentResp::ContainerDetail(d) => Ok(Json(json!(d))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct LogsQuery {
    tail: Option<u32>,
    #[serde(default)]
    engine: String,
}

async fn container_logs(State(app): State<Arc<App>>, Authed(s): Authed, Path(id): Path<String>, Query(q): Query<LogsQuery>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::ContainerLogs { session: s.token, id, tail: q.tail.unwrap_or(300), engine: q.engine }).await? {
        AgentResp::ContainerLogs { lines } => Ok(Json(json!(lines))),
        _ => Err(unexpected()),
    }
}

async fn container_op(State(app): State<Arc<App>>, Authed(s): Authed, Path((id, op)): Path<(String, String)>, Query(q): Query<EngineQuery>) -> ApiResult<Json<serde_json::Value>> {
    let action = match op.as_str() {
        "start" => ContainerOp::Start,
        "stop" => ContainerOp::Stop,
        "restart" => ContainerOp::Restart,
        "remove" => ContainerOp::Remove,
        // Pull the image and recreate on it / recreate as is.
        "update" | "recreate" => return done(&app, Request::RecreateContainer { session: s.token, id, pull: op == "update", watchtower: None, engine: q.engine }).await,
        _ => return Err(ApiError(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "unknown operation".into())),
    };
    done(&app, Request::ContainerAction { session: s.token, id, action, engine: q.engine }).await
}

#[derive(Deserialize)]
struct OnOff {
    on: bool,
}

async fn container_auto_update(State(app): State<Arc<App>>, Authed(s): Authed, Path(id): Path<String>, Query(q): Query<EngineQuery>, Json(b): Json<OnOff>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SetAutoUpdate { session: s.token, id, on: b.on, engine: q.engine }).await
}

async fn docker_images(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<EngineQuery>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Images { session: s.token, engine: q.engine }).await? {
        AgentResp::Images { images } => Ok(Json(json!(images))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct PruneBody {
    #[serde(default)]
    all: bool,
}

async fn docker_prune_images(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<EngineQuery>, Json(b): Json<PruneBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::PruneImages { session: s.token, all: b.all, engine: q.engine }).await
}

async fn docker_remove_image(State(app): State<Arc<App>>, Authed(s): Authed, Path(id): Path<String>, Query(q): Query<EngineQuery>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::RemoveImage { session: s.token, id, engine: q.engine }).await
}

async fn docker_volumes(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::DockerVolumes { session: s.token }).await? {
        AgentResp::DockerVolumes { volumes } => Ok(Json(json!(volumes))),
        _ => Err(unexpected()),
    }
}

async fn docker_prune_volumes(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::PruneDockerVolumes { session: s.token }).await
}

async fn docker_remove_volume(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::RemoveDockerVolume { session: s.token, name }).await
}

async fn watchtower_configure(State(app): State<Arc<App>>, Authed(s): Authed, Json(settings): Json<WatchtowerSettings>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::ConfigureWatchtower { session: s.token, settings }).await
}

#[derive(Deserialize)]
struct WatchtowerSetup {
    image: String,
    settings: WatchtowerSettings,
}

async fn watchtower_setup(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<WatchtowerSetup>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SetupWatchtower { session: s.token, image: b.image, settings: b.settings }).await
}

async fn watchtower_run(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::WatchtowerRunNow { session: s.token }).await
}

/// Asks for the password (via the usual reauth flow) before the UI opens a
/// terminal: a WebSocket can't show that prompt itself.
async fn elevate(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Elevate { session: s.token }).await? {
        AgentResp::Ok => Ok(Json(json!({ "ok": true }))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct TermQuery {
    cols: Option<u16>,
    rows: Option<u16>,
    #[serde(default)]
    engine: String,
}

/// Container shell over WebSocket: binary messages are terminal bytes both ways;
/// text messages are control ({"cols","rows"} from the browser; {"exit"} or
/// {"error"} from here).
async fn terminal_ws(
    State(app): State<Arc<App>>,
    uri: Uri,
    headers: HeaderMap,
    Authed(s): Authed,
    Path(id): Path<String>,
    Query(q): Query<TermQuery>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if !same_origin(&headers, &uri) {
        return Err(ApiError(StatusCode::FORBIDDEN, ErrorCode::Forbidden, "bad origin".into()));
    }
    let (cols, rows) = (q.cols.unwrap_or(80), q.rows.unwrap_or(24));
    let engine = q.engine.clone();
    Ok(ws.on_upgrade(move |socket| terminal_bridge(app, socket, Request::ExecAttach { session: s.token, id, cols, rows, engine })))
}

/// The host shell (Terminal page); same protocol as the container terminal.
async fn host_terminal_ws(
    State(app): State<Arc<App>>,
    uri: Uri,
    headers: HeaderMap,
    Authed(s): Authed,
    Query(q): Query<TermQuery>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if !same_origin(&headers, &uri) {
        return Err(ApiError(StatusCode::FORBIDDEN, ErrorCode::Forbidden, "bad origin".into()));
    }
    let req = Request::HostShell { session: s.token, cols: q.cols.unwrap_or(80), rows: q.rows.unwrap_or(24) };
    Ok(ws.on_upgrade(move |socket| terminal_bridge(app, socket, req)))
}

#[derive(Deserialize)]
struct JobQuery {
    kind: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    network: String,
}

/// A background job's output; same protocol as the terminals, but nothing goes to the job.
async fn job_output_ws(
    State(app): State<Arc<App>>,
    uri: Uri,
    headers: HeaderMap,
    Authed(s): Authed,
    Query(q): Query<JobQuery>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if !same_origin(&headers, &uri) {
        return Err(ApiError(StatusCode::FORBIDDEN, ErrorCode::Forbidden, "bad origin".into()));
    }
    let req = Request::JobOutput { session: s.token, kind: q.kind, user: q.user, network: q.network };
    Ok(ws.on_upgrade(move |socket| terminal_bridge(app, socket, req)))
}

/// `req` is ExecAttach, VmAttach, HostShell or JobOutput: after the agent's Ok the connection carries raw frames.
async fn terminal_bridge(app: Arc<App>, mut ws: WebSocket, req: Request) {
    use proto::framing::{self, EXEC_DATA, EXEC_EXIT, EXEC_RESIZE};
    let r: anyhow::Result<()> = async {
        let stream = tokio::net::UnixStream::connect(&app.agent_socket).await?;
        let mut conn = framing::framed(stream);
        framing::send(&mut conn, &req).await?;
        match framing::recv::<_, AgentResp>(&mut conn).await? {
            Some(AgentResp::Ok) => {}
            Some(AgentResp::Error { code, message }) => {
                let _ = ws.send(Message::Text(json!({ "error": message, "code": code }).to_string().into())).await;
                return Ok(());
            }
            _ => anyhow::bail!("unexpected reply from the agent"),
        }
        let mut keepalive = tokio::time::interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                f = framing::recv_raw(&mut conn) => match f? {
                    None => break,
                    Some((EXEC_DATA, d)) => if ws.send(Message::Binary(d.into())).await.is_err() { break },
                    Some((EXEC_EXIT, d)) => {
                        let _ = ws.send(Message::Text(json!({ "exit": String::from_utf8_lossy(&d) }).to_string().into())).await;
                        break;
                    }
                    Some(_) => {}
                },
                m = ws.recv() => match m {
                    Some(Ok(Message::Binary(b))) => framing::send_raw(&mut conn, EXEC_DATA, &b).await?,
                    Some(Ok(Message::Text(t))) => {
                        let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                        if let (Some(c), Some(r)) = (v["cols"].as_u64(), v["rows"].as_u64()) {
                            let mut b = (c.min(500) as u16).to_be_bytes().to_vec();
                            b.extend((r.min(300) as u16).to_be_bytes());
                            framing::send_raw(&mut conn, EXEC_RESIZE, &b).await?;
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    // Closed by the browser: dropping `conn` ends the shell.
                    _ => break,
                },
                _ = keepalive.tick() => {
                    if ws.send(Message::Ping(Default::default())).await.is_err() { break; }
                }
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = r {
        tracing::warn!("terminal: {e:#}");
        let _ = ws.send(Message::Text(json!({ "error": "the terminal connection failed" }).to_string().into())).await;
    }
    let _ = ws.send(Message::Close(None)).await;
}

// ---------------- Files ----------------

#[derive(Deserialize)]
struct PathQuery {
    path: String,
}

#[derive(Deserialize)]
struct PathBody {
    path: String,
}

#[derive(Deserialize)]
struct PathsBody {
    paths: Vec<String>,
}

async fn fs_places(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::FsPlaces { session: s.token }).await? {
        AgentResp::FsPlaces { places } => Ok(Json(json!(places))),
        _ => Err(unexpected()),
    }
}

async fn fs_list(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<PathQuery>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::FsList { session: s.token, path: q.path }).await? {
        AgentResp::FsListing(l) => Ok(Json(json!(l))),
        _ => Err(unexpected()),
    }
}

async fn fs_stat(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<PathQuery>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::FsStat { session: s.token, path: q.path }).await? {
        AgentResp::FsInfo(i) => Ok(Json(json!(i))),
        _ => Err(unexpected()),
    }
}

async fn fs_mkdir(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<PathBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::FsMkdir { session: s.token, path: b.path }).await
}

#[derive(Deserialize)]
struct AccessBody {
    #[serde(default)]
    write: Vec<String>,
    #[serde(default)]
    read: Vec<String>,
    #[serde(default)]
    recursive: bool,
}

/// 204 when the session may write/read those paths now; otherwise the agent's error
/// (reauth_required makes the browser ask for the password first).
async fn fs_access(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<AccessBody>) -> ApiResult<StatusCode> {
    match call(&app, Request::FsAccess { session: s.token, write: b.write, read: b.read, recursive: b.recursive }).await? {
        AgentResp::Ok => Ok(StatusCode::NO_CONTENT),
        _ => Err(unexpected()),
    }
}

async fn fs_new_file(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<PathBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::FsNewFile { session: s.token, path: b.path }).await
}

#[derive(Deserialize)]
struct RenameBody {
    path: String,
    name: String,
}

async fn fs_rename(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<RenameBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::FsRename { session: s.token, path: b.path, name: b.name }).await
}

async fn fs_delete(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<PathsBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::FsDelete { session: s.token, paths: b.paths }).await
}

#[derive(Deserialize)]
struct AttrsBody {
    paths: Vec<String>,
    owner: Option<String>,
    group: Option<String>,
    mode: Option<u32>,
    #[serde(default)]
    recursive: bool,
}

async fn fs_attrs(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<AttrsBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::FsSetAttrs { session: s.token, paths: b.paths, owner: b.owner, group: b.group, mode: b.mode, recursive: b.recursive }).await
}

#[derive(Deserialize)]
struct TransferBody {
    op: proto::FsOp,
    sources: Vec<String>,
    dest: String,
    #[serde(default = "yes")]
    skip_identical: bool,
}

fn yes() -> bool {
    true
}

async fn fs_transfer(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<TransferBody>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::FsTransfer { session: s.token, kind: b.op, sources: b.sources, dest: b.dest, skip_identical: b.skip_identical }).await? {
        AgentResp::FsJobStarted { id } => Ok(Json(json!({ "id": id }))),
        _ => Err(unexpected()),
    }
}

async fn fs_jobs(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::FsJobs { session: s.token }).await? {
        AgentResp::FsJobs { jobs } => Ok(Json(json!(jobs))),
        _ => Err(unexpected()),
    }
}

async fn fs_job_control(State(app): State<Arc<App>>, Authed(s): Authed, Path((id, action)): Path<(u64, String)>) -> ApiResult<Json<serde_json::Value>> {
    let action: proto::FsJobAction = serde_json::from_value(json!(action)).map_err(|_| ApiError(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "unknown action".into()))?;
    match call(&app, Request::FsJobControl { session: s.token, id, action }).await? {
        AgentResp::Ok => Ok(Json(json!({ "ok": true }))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct ResolveBody {
    choice: proto::FsChoice,
    #[serde(default)]
    apply_all: bool,
}

async fn fs_resolve(State(app): State<Arc<App>>, Authed(s): Authed, Path(id): Path<u64>, Json(b): Json<ResolveBody>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::FsResolve { session: s.token, id, choice: b.choice, apply_all: b.apply_all }).await? {
        AgentResp::Ok => Ok(Json(json!({ "ok": true }))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct PartialQuery {
    dir: String,
    name: String,
}

async fn fs_partial(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<PartialQuery>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::FsPartial { session: s.token, dir: q.dir, name: q.name }).await? {
        AgentResp::FsPartial { size } => Ok(Json(json!({ "size": size }))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct DownloadQuery {
    path: String,
    inline: Option<bool>,
}

/// Text-like extensions shown as plain text in a preview.
const TEXT_EXT: &[&str] = &["txt", "md", "log", "conf", "cfg", "ini", "json", "yaml", "yml", "toml", "xml", "csv", "sh", "py", "rs", "js", "ts", "c", "h", "go", "service", "env", "list", "srt", "nfo"];

fn content_disposition(kind: &str, name: &str) -> String {
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' }).collect();
    let enc: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{enc}")
}

/// Download (or preview) one file. Supports "Range: bytes=N-" so
/// browsers can resume and seek in videos.
async fn fs_download(State(app): State<Arc<App>>, headers: HeaderMap, Authed(s): Authed, Query(q): Query<DownloadQuery>) -> ApiResult<Response> {
    use proto::framing::{self, STREAM_DATA, STREAM_ERROR};
    let offset = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|r| r.strip_suffix('-'))
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0);
    let stream = tokio::net::UnixStream::connect(&app.agent_socket).await.map_err(anyhow::Error::from)?;
    let mut conn = framing::framed(stream);
    framing::send(&mut conn, &Request::FsRead { session: s.token, path: q.path, offset }).await?;
    let (name, size) = match framing::recv::<_, AgentResp>(&mut conn).await? {
        Some(AgentResp::FsStream { name, size, .. }) => (name, size),
        Some(AgentResp::Error { code, message }) => return Err(agent_error(code, message)),
        _ => return Err(unexpected()),
    };
    let body = futures::stream::unfold(Some(conn), |conn| async move {
        let mut conn = conn?;
        match framing::recv_raw(&mut conn).await {
            Ok(Some((STREAM_DATA, d))) => Some((Ok::<_, std::io::Error>(axum::body::Bytes::from(d)), Some(conn))),
            Ok(Some((STREAM_ERROR, d))) => Some((Err(std::io::Error::other(String::from_utf8_lossy(&d).into_owned())), None)),
            _ => None,
        }
    });
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let guessed = mime_guess::from_path(&name).first_or_octet_stream().essence_str().to_string();
    // Inline only for types the browser shows without running anything of ours.
    let safe = (guessed.starts_with("image/") && guessed != "image/svg+xml") || guessed.starts_with("video/") || guessed.starts_with("audio/");
    let text = TEXT_EXT.contains(&ext.as_str());
    let inline = q.inline.unwrap_or(false) && (safe || text);
    let ctype = if inline && text { "text/plain; charset=utf-8".to_string() } else if inline { guessed } else { "application/octet-stream".to_string() };
    let mut resp = Response::builder()
        .header(header::CONTENT_TYPE, ctype)
        .header(header::CONTENT_DISPOSITION, content_disposition(if inline { "inline" } else { "attachment" }, &name))
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'")
        .header(header::CACHE_CONTROL, "no-store");
    resp = resp.header(header::ACCEPT_RANGES, "bytes").header(header::CONTENT_LENGTH, size.saturating_sub(offset));
    if offset > 0 {
        resp = resp.status(StatusCode::PARTIAL_CONTENT).header(header::CONTENT_RANGE, format!("bytes {offset}-{}/{size}", size.saturating_sub(1)));
    }
    resp.body(axum::body::Body::from_stream(body)).map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, e.to_string()))
}

#[derive(Deserialize)]
struct ZipQuery {
    /// JSON array of paths, all in one folder.
    paths: String,
}

/// Folders (or several items) as one stored zip, streamed with an exact length.
async fn fs_zip(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<ZipQuery>) -> ApiResult<Response> {
    use proto::framing::{self, STREAM_DATA, STREAM_ERROR};
    let paths: Vec<String> = serde_json::from_str(&q.paths).map_err(|_| ApiError(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "paths must be a JSON list".into()))?;
    let stream = tokio::net::UnixStream::connect(&app.agent_socket).await.map_err(anyhow::Error::from)?;
    let mut conn = framing::framed(stream);
    framing::send(&mut conn, &Request::FsZip { session: s.token, paths }).await?;
    let (name, size) = match framing::recv::<_, AgentResp>(&mut conn).await? {
        Some(AgentResp::FsStream { name, size, .. }) => (name, size),
        Some(AgentResp::Error { code, message }) => return Err(agent_error(code, message)),
        _ => return Err(unexpected()),
    };
    let body = futures::stream::unfold(Some(conn), |conn| async move {
        let mut conn = conn?;
        match framing::recv_raw(&mut conn).await {
            Ok(Some((STREAM_DATA, d))) => Some((Ok::<_, std::io::Error>(axum::body::Bytes::from(d)), Some(conn))),
            Ok(Some((STREAM_ERROR, d))) => Some((Err(std::io::Error::other(String::from_utf8_lossy(&d).into_owned())), None)),
            _ => None,
        }
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "application/zip")
        .header(header::CONTENT_DISPOSITION, content_disposition("attachment", &name))
        .header(header::CONTENT_LENGTH, size)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        .body(axum::body::Body::from_stream(body))
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, e.to_string()))
}

#[derive(Deserialize)]
struct UploadQuery {
    dir: String,
    name: String,
    offset: Option<u64>,
    replace: Option<bool>,
}

/// Raw request body → the agent, which writes `.<name>.smpart` and renames it at the end.
async fn fs_upload(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<UploadQuery>, body: axum::body::Body) -> ApiResult<Json<serde_json::Value>> {
    use futures::StreamExt;
    use proto::framing::{self, STREAM_DATA, STREAM_END};
    let stream = tokio::net::UnixStream::connect(&app.agent_socket).await.map_err(anyhow::Error::from)?;
    let mut conn = framing::framed(stream);
    let req = Request::FsWrite { session: s.token, dir: q.dir, name: q.name, offset: q.offset.unwrap_or(0), replace: q.replace.unwrap_or(false) };
    framing::send(&mut conn, &req).await?;
    match framing::recv::<_, AgentResp>(&mut conn).await? {
        Some(AgentResp::Ok) => {}
        Some(AgentResp::Error { code, message }) => return Err(agent_error(code, message)),
        _ => return Err(unexpected()),
    }
    let mut data = body.into_data_stream();
    while let Some(chunk) = data.next().await {
        let chunk = chunk.map_err(|e| ApiError(StatusCode::BAD_REQUEST, ErrorCode::Invalid, format!("the upload broke off: {e}")))?;
        for piece in chunk.chunks(1 << 20) {
            framing::send_raw(&mut conn, STREAM_DATA, piece).await?;
        }
    }
    framing::send_raw(&mut conn, STREAM_END, &[]).await?;
    match framing::recv::<_, AgentResp>(&mut conn).await? {
        Some(AgentResp::Done { message }) => Ok(Json(json!({ "message": message }))),
        Some(AgentResp::Error { code, message }) => Err(agent_error(code, message)),
        _ => Err(unexpected()),
    }
}

// ---------------- Processes ----------------

/// Most PIDs one details request looks at for sockets.
const fn procs_max() -> usize {
    1024
}

async fn ice_overview(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::IceOverview { session: s.token }).await? {
        AgentResp::IceOverview(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

async fn ark_overview(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::ArkOverview { session: s.token }).await? {
        AgentResp::ArkOverview(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

async fn ark_job(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsJobBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::ArkJob { session: s.token, user: b.user, args: b.args }).await
}

async fn ark_secret(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsPhraseBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::ArkSecret { session: s.token, user: b.user, phrase: b.phrase }).await
}

async fn ark_validator(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsNameBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::ArkValidatorName { session: s.token, user: b.user, name: b.name }).await
}

async fn ark_logs(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<MsLogsQuery>) -> ApiResult<Json<serde_json::Value>> {
    let sources = q.sources.split(',').map(str::trim).filter(|r| !r.is_empty()).map(String::from).take(8).collect();
    match call(&app, Request::ArkLogs { session: s.token, user: q.user, sources, cursor: q.cursor, lines: q.lines.unwrap_or(300) }).await? {
        AgentResp::IceLogs { lines, cursor } => Ok(Json(json!({ "lines": lines, "cursor": cursor }))),
        _ => Err(unexpected()),
    }
}

async fn ark_cancel(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsUserBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::ArkCancel { session: s.token, user: b.user }).await
}

async fn ark_dismiss(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsUserBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::ArkDismiss { session: s.token, user: b.user }).await
}

async fn ms_overview(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::MsOverview { session: s.token }).await? {
        AgentResp::MsOverview(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct MsJobBody {
    user: String,
    args: Vec<String>,
}

async fn ms_job(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsJobBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::MsJob { session: s.token, user: b.user, args: b.args }).await
}

#[derive(Deserialize)]
struct MsPhraseBody {
    user: String,
    phrase: proto::Secret,
}

async fn ms_secret(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsPhraseBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::MsSecret { session: s.token, user: b.user, phrase: b.phrase }).await
}

async fn ms_tbw_phrase(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsPhraseBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::MsTbwPhrase { session: s.token, user: b.user, phrase: b.phrase }).await
}

#[derive(Deserialize)]
struct MsNameBody {
    user: String,
    name: String,
}

async fn ms_validator(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsNameBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::MsValidatorName { session: s.token, user: b.user, name: b.name }).await
}

#[derive(Deserialize)]
struct MsTbwSettingsBody {
    user: String,
    settings: proto::ArkTbwSettings,
}

async fn ms_tbw_settings(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsTbwSettingsBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::MsTbwSettings { session: s.token, user: b.user, settings: b.settings }).await
}

#[derive(Deserialize)]
struct MsLogsQuery {
    user: String,
    #[serde(default)]
    sources: String,
    #[serde(default)]
    cursor: String,
    lines: Option<u32>,
}

async fn ms_logs(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<MsLogsQuery>) -> ApiResult<Json<serde_json::Value>> {
    let sources = q.sources.split(',').map(str::trim).filter(|r| !r.is_empty()).map(String::from).take(8).collect();
    match call(&app, Request::MsLogs { session: s.token, user: q.user, sources, cursor: q.cursor, lines: q.lines.unwrap_or(300) }).await? {
        AgentResp::IceLogs { lines, cursor } => Ok(Json(json!({ "lines": lines, "cursor": cursor }))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct MsUserBody {
    user: String,
}

async fn ms_cancel(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsUserBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::MsCancel { session: s.token, user: b.user }).await
}

async fn ms_dismiss(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<MsUserBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::MsDismiss { session: s.token, user: b.user }).await
}

async fn ice_tools(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::IceInstallTools { session: s.token }).await? {
        AgentResp::Done { message } => Ok(Json(json!({ "message": message }))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct IceJobBody {
    user: String,
    network: String,
    args: Vec<String>,
    #[serde(default)]
    passphrase: Option<proto::Secret>,
    #[serde(default)]
    pass_kind: String,
}

async fn ice_job(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<IceJobBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::IceJob { session: s.token, user: b.user, network: b.network, args: b.args, passphrase: b.passphrase, pass_kind: b.pass_kind }).await
}

#[derive(Deserialize)]
struct IceTbwSettingsBody {
    user: String,
    settings: proto::IceTbwSettings,
}

async fn ice_tbw_settings(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<IceTbwSettingsBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::IceTbwSettings { session: s.token, user: b.user, settings: b.settings }).await
}

#[derive(Deserialize)]
struct IceTbwPhraseBody {
    user: String,
    phrase: proto::Secret,
}

async fn ice_tbw_phrase(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<IceTbwPhraseBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::IceTbwPhrase { session: s.token, user: b.user, phrase: b.phrase }).await
}

#[derive(Deserialize)]
struct IceNodeBody {
    user: String,
    network: String,
}

async fn ice_cancel(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<IceNodeBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::IceCancel { session: s.token, user: b.user, network: b.network }).await
}

async fn ice_dismiss(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<IceNodeBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::IceDismiss { session: s.token, user: b.user, network: b.network }).await
}

#[derive(Deserialize)]
struct IceLogsQuery {
    user: String,
    network: String,
    /// Comma-separated roles; empty for all.
    #[serde(default)]
    roles: String,
    #[serde(default)]
    cursor: String,
    lines: Option<u32>,
}

async fn ice_logs(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<IceLogsQuery>) -> ApiResult<Json<serde_json::Value>> {
    let roles = q.roles.split(',').map(str::trim).filter(|r| !r.is_empty()).map(String::from).take(8).collect();
    match call(&app, Request::IceLogs { session: s.token, user: q.user, network: q.network, roles, cursor: q.cursor, lines: q.lines.unwrap_or(300) }).await? {
        AgentResp::IceLogs { lines, cursor } => Ok(Json(json!({ "lines": lines, "cursor": cursor }))),
        _ => Err(unexpected()),
    }
}

async fn processes(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Processes { session: s.token }).await? {
        AgentResp::Processes(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct DetailQuery {
    /// Comma-separated PIDs of the rest of the program.
    #[serde(default)]
    with: String,
}

async fn process_detail(State(app): State<Arc<App>>, Authed(s): Authed, Path(pid): Path<u32>, Query(q): Query<DetailQuery>) -> ApiResult<Json<serde_json::Value>> {
    let with = q.with.split(',').filter_map(|x| x.trim().parse().ok()).take(procs_max()).collect();
    match call(&app, Request::ProcessDetail { session: s.token, pid, with }).await? {
        AgentResp::ProcessDetail(d) => Ok(Json(json!(d))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct SignalBody {
    signal: proto::ProcSignal,
    started: u64,
    #[serde(default)]
    tree: bool,
}

async fn process_signal(State(app): State<Arc<App>>, Authed(s): Authed, Path(pid): Path<u32>, Json(b): Json<SignalBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SignalProcess { session: s.token, pid, started: b.started, signal: b.signal, tree: b.tree }).await
}

#[derive(Deserialize)]
struct UnitSignalBody {
    units: Vec<String>,
    signal: proto::ProcSignal,
}

async fn unit_signal(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<UnitSignalBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SignalUnit { session: s.token, units: b.units, signal: b.signal }).await
}

#[derive(Deserialize)]
struct NiceBody {
    nice: i32,
    started: u64,
}

async fn process_nice(State(app): State<Arc<App>>, Authed(s): Authed, Path(pid): Path<u32>, Json(b): Json<NiceBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::ReniceProcess { session: s.token, pid, started: b.started, nice: b.nice }).await
}

// ---------------- VMs ----------------

async fn vms(State(app): State<Arc<App>>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::Vms { session: s.token }).await? {
        AgentResp::Vms(o) => Ok(Json(json!(o))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct ImagesQuery {
    refresh: Option<bool>,
}

async fn vm_images(State(app): State<Arc<App>>, Authed(s): Authed, Query(q): Query<ImagesQuery>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::VmImages { session: s.token, refresh: q.refresh.unwrap_or(false) }).await? {
        AgentResp::VmImages { images, error } => Ok(Json(json!({ "images": images, "error": error }))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct VmSetupBody {
    storage: Option<String>,
}

async fn vm_setup(State(app): State<Arc<App>>, Authed(s): Authed, Json(b): Json<VmSetupBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SetupIncus { session: s.token, storage: b.storage }).await
}

async fn vm_create(State(app): State<Arc<App>>, Authed(s): Authed, Json(spec): Json<proto::NewVm>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::CreateVm { session: s.token, spec }).await
}

#[derive(Deserialize)]
struct VmActionBody {
    action: proto::VmAction,
}

async fn vm_action(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>, Json(b): Json<VmActionBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::VmAction { session: s.token, name, action: b.action }).await
}

async fn vm_delete(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::DeleteVm { session: s.token, name }).await
}

#[derive(Deserialize)]
struct VmSnapBody {
    op: proto::VmSnapshotOp,
    snapshot: String,
}

async fn vm_snapshot(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>, Json(b): Json<VmSnapBody>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::VmSnapshot { session: s.token, name, snap_op: b.op, snapshot: b.snapshot }).await
}

async fn vm_limits(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>, Json(limits): Json<proto::VmLimits>) -> ApiResult<Json<serde_json::Value>> {
    done(&app, Request::SetVmLimits { session: s.token, name, limits }).await
}

async fn vm_dismiss(State(app): State<Arc<App>>, Authed(s): Authed, Path(name): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    match call(&app, Request::DismissVmCreate { session: s.token, name }).await? {
        AgentResp::Ok => Ok(Json(json!({ "ok": true }))),
        _ => Err(unexpected()),
    }
}

#[derive(Deserialize)]
struct VmTermQuery {
    kind: Option<proto::VmTerm>,
    cols: Option<u16>,
    rows: Option<u16>,
}

/// VM shell or serial console; same protocol as the container terminal.
async fn vm_terminal_ws(
    State(app): State<Arc<App>>,
    uri: Uri,
    headers: HeaderMap,
    Authed(s): Authed,
    Path(name): Path<String>,
    Query(q): Query<VmTermQuery>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if !same_origin(&headers, &uri) {
        return Err(ApiError(StatusCode::FORBIDDEN, ErrorCode::Forbidden, "bad origin".into()));
    }
    let req = Request::VmAttach { session: s.token, name, kind: q.kind.unwrap_or(proto::VmTerm::Shell), cols: q.cols.unwrap_or(80), rows: q.rows.unwrap_or(24) };
    Ok(ws.on_upgrade(move |socket| terminal_bridge(app, socket, req)))
}
