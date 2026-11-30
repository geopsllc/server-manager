use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use proto::{ErrorCode, Response, Role, SessionInfo};

pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
pub const MAX_LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);
/// How long a password (re-)entry keeps "sudo mode" open.
pub const ELEVATED_WINDOW: Duration = Duration::from_secs(5 * 60);

const FAIL_WINDOW: Duration = Duration::from_secs(5 * 60);
const MAX_FAILS: usize = 5;

struct Session {
    username: String,
    role: Role,
    created: Instant,
    last_seen: Instant,
    last_auth: Instant,
}

#[derive(Clone, Copy)]
pub enum Need {
    Viewer,
    Admin,
    /// Admin with a password entered within ELEVATED_WINDOW.
    Elevated,
}

pub struct Sessions {
    inner: Mutex<HashMap<String, Session>>,
    /// Failed login timestamps per key ("u:<user>" and "a:<addr>").
    failures: Mutex<HashMap<String, Vec<Instant>>>,
}

impl Sessions {
    pub fn new() -> Self {
        Self { inner: Mutex::new(HashMap::new()), failures: Mutex::new(HashMap::new()) }
    }

    /// `elevated`: whether the login itself opens the re-auth window (it does in
    /// production; mock mode starts closed so the re-auth dialog can be exercised).
    pub fn create(&self, username: String, role: Role, elevated: bool) -> SessionInfo {
        let mut buf = [0u8; 32];
        getrandom::fill(&mut buf).expect("OS RNG");
        let token: String = buf.iter().map(|b| format!("{b:02x}")).collect();
        let now = Instant::now();
        let last_auth = if elevated { now } else { now.checked_sub(ELEVATED_WINDOW).unwrap_or(now) };
        let s = Session { username, role, created: now, last_seen: now, last_auth };
        let info = info(&token, &s);
        self.inner.lock().unwrap().insert(token, s);
        info
    }

    pub fn check(&self, token: &str, need: Need) -> Result<SessionInfo, Response> {
        let mut map = self.inner.lock().unwrap();
        let now = Instant::now();
        let Some(s) = map.get_mut(token) else {
            return Err(crate::err(ErrorCode::Unauthenticated, "not logged in"));
        };
        if now - s.last_seen > IDLE_TIMEOUT || now - s.created > MAX_LIFETIME {
            map.remove(token);
            return Err(crate::err(ErrorCode::Unauthenticated, "session expired"));
        }
        s.last_seen = now;
        match need {
            Need::Viewer => {}
            Need::Admin | Need::Elevated if s.role != Role::Admin => {
                return Err(crate::err(ErrorCode::Forbidden, "admin rights required"));
            }
            Need::Elevated if now - s.last_auth > ELEVATED_WINDOW => {
                return Err(crate::err(ErrorCode::ReauthRequired, "confirm your password to continue"));
            }
            _ => {}
        }
        Ok(info(token, s))
    }

    pub fn username(&self, token: &str) -> Option<String> {
        self.inner.lock().unwrap().get(token).map(|s| s.username.clone())
    }

    pub fn mark_reauth(&self, token: &str) -> Option<SessionInfo> {
        let mut map = self.inner.lock().unwrap();
        let s = map.get_mut(token)?;
        s.last_auth = Instant::now();
        Some(info(token, s))
    }

    pub fn remove(&self, token: &str) {
        self.inner.lock().unwrap().remove(token);
    }

    pub fn reap(&self) {
        let now = Instant::now();
        self.inner
            .lock()
            .unwrap()
            .retain(|_, s| now - s.last_seen <= IDLE_TIMEOUT && now - s.created <= MAX_LIFETIME);
        self.failures.lock().unwrap().retain(|_, v| {
            v.retain(|t| now - *t <= FAIL_WINDOW);
            !v.is_empty()
        });
    }

    pub fn rate_limited(&self, keys: &[String]) -> bool {
        let now = Instant::now();
        let map = self.failures.lock().unwrap();
        keys.iter().any(|k| {
            map.get(k).is_some_and(|v| v.iter().filter(|t| now - **t <= FAIL_WINDOW).count() >= MAX_FAILS)
        })
    }

    pub fn record_failure(&self, keys: &[String]) {
        let mut map = self.failures.lock().unwrap();
        for k in keys {
            map.entry(k.clone()).or_default().push(Instant::now());
        }
    }

    pub fn clear_failures(&self, keys: &[String]) {
        let mut map = self.failures.lock().unwrap();
        for k in keys {
            map.remove(k);
        }
    }
}

fn info(token: &str, s: &Session) -> SessionInfo {
    let left = ELEVATED_WINDOW.saturating_sub(s.last_auth.elapsed());
    SessionInfo {
        token: token.to_string(),
        username: s.username.clone(),
        role: s.role,
        elevated_secs: if s.role == Role::Admin { left.as_secs() } else { 0 },
    }
}
