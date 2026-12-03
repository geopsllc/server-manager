//! PAM login and group-based authorization.

use proto::{ErrorCode, Response, Role};
use tracing::{info, warn};

use crate::{Agent, accounts, err};

pub const ADMIN_GROUPS: &[&str] = &["sudo", "server-manager-admin"];
pub const VIEWER_GROUPS: &[&str] = &["server-manager-viewer"];
/// PAM service file shipped in packaging/pam/server-manager.
const PAM_SERVICE: &str = "server-manager";

pub async fn login(agent: &Agent, username: String, password: String, remote: Option<String>) -> Response {
    let mut keys = vec![format!("u:{username}")];
    if let Some(a) = &remote {
        keys.push(format!("a:{a}"));
    }
    // These lines have a fixed shape: the Security page and fail2ban's server-manager
    // filter read them ("rhost=" is the browser's address as the web server saw it).
    let rhost = remote.as_deref().unwrap_or("-");
    if agent.sessions.rate_limited(&keys) {
        warn!("login rate limited; rhost={rhost} user={username}");
        return err(ErrorCode::RateLimited, "too many failed attempts, try again in a few minutes");
    }
    if !proto::validate::username(&username) || password.is_empty() {
        agent.sessions.record_failure(&keys);
        // Never log a name that failed validation: it could forge a second "rhost=".
        warn!("authentication failure; rhost={rhost} user=(invalid)");
        return err(ErrorCode::Unauthenticated, "invalid username or password");
    }

    let role = match authenticate(agent.mock, &username, &password).await {
        Ok(role) => role,
        Err(resp) => {
            agent.sessions.record_failure(&keys);
            warn!("authentication failure; rhost={rhost} user={username}");
            return resp;
        }
    };
    agent.sessions.clear_failures(&keys);
    info!("login accepted; rhost={rhost} user={username} role={role:?}");
    Response::Session(agent.sessions.create(username, role, !agent.mock))
}

pub async fn reauth(agent: &Agent, token: &str, password: String) -> Response {
    let Some(username) = agent.sessions.username(token) else {
        return err(ErrorCode::Unauthenticated, "not logged in");
    };
    let keys = vec![format!("u:{username}")];
    if agent.sessions.rate_limited(&keys) {
        return err(ErrorCode::RateLimited, "too many failed attempts, try again in a few minutes");
    }
    match authenticate(agent.mock, &username, &password).await {
        Ok(_) => {
            agent.sessions.clear_failures(&keys);
            info!(%username, "re-authenticated");
            match agent.sessions.mark_reauth(token) {
                Some(s) => Response::Session(s),
                None => err(ErrorCode::Unauthenticated, "not logged in"),
            }
        }
        Err(resp) => {
            agent.sessions.record_failure(&keys);
            resp
        }
    }
}

/// Verify the password with PAM, then derive the role from group membership.
async fn authenticate(mock: bool, username: &str, password: &str) -> Result<Role, Response> {
    let bad = || err(ErrorCode::Unauthenticated, "invalid username or password");

    if mock {
        return Ok(if username == "viewer" { Role::Viewer } else { Role::Admin });
    }

    let user = accounts::lookup_user(username).ok_or_else(bad)?;
    if user.uid == 0 {
        return Err(err(ErrorCode::Forbidden, "root login is disabled; use a sudoer account"));
    }

    let (u, p) = (username.to_string(), password.to_string());
    let ok = tokio::task::spawn_blocking(move || pam_check(&u, &p)).await.unwrap_or(false);
    if !ok {
        return Err(bad());
    }

    let groups = accounts::groups_of(&user);
    if groups.iter().any(|g| ADMIN_GROUPS.contains(&g.as_str())) {
        Ok(Role::Admin)
    } else if groups.iter().any(|g| VIEWER_GROUPS.contains(&g.as_str())) {
        Ok(Role::Viewer)
    } else {
        Err(err(ErrorCode::Forbidden, "this account is not allowed to use server manager"))
    }
}

#[cfg(target_os = "linux")]
fn pam_check(username: &str, password: &str) -> bool {
    crate::pam::authenticate(PAM_SERVICE, username, password)
}

#[cfg(not(target_os = "linux"))]
fn pam_check(_username: &str, _password: &str) -> bool {
    let _ = PAM_SERVICE;
    false
}
