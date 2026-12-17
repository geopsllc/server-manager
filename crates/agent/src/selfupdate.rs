//! Server Manager updating itself, for installs from a GitHub release (tools/get.sh).
//!
//! A release build knows its tag: the release workflows build with SM_RELEASE set
//! (vX.Y.Z on main, nodes-vX.Y.Z-N on the nodes branch). A source build has none,
//! and never checks. The check asks GitHub's API, in the background and at most every
//! few hours, for the newest release on the build's own channel that has a build for
//! this machine. Installing does what get.sh does (download, SHA-256 check, unpack,
//! packaging/install-root.sh) as a software job: its own systemd unit, so it carries on
//! while install-root.sh restarts the agent and the web service, and the restarted agent
//! picks it back up.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use proto::SelfUpdate;
use serde_json::Value;
use tokio::process::Command;

use crate::software;

pub const REPO: &str = "geopsllc/server-manager";
/// How often to ask GitHub (whenever the Overview asks and the last check is older), and how
/// soon to ask again after a failed check.
const EVERY: Duration = Duration::from_secs(10 * 60);
const RETRY: Duration = Duration::from_secs(10 * 60);
/// Where the release is unpacked while it installs (removed afterwards).
const DIR: &str = "/var/lib/server-manager/self-update";
const TITLE: &str = "Updating Server Manager";

#[derive(Clone, Default)]
struct Check {
    latest: String,
    url: String,
    published: i64,
    error: String,
    at: i64,
}

pub struct State {
    mock: bool,
    last: Mutex<Option<(Instant, Check)>>,
    checking: AtomicBool,
    /// Preview: the release "installed" by the last update, and one whose job still runs.
    mock_release: Mutex<Option<String>>,
    mock_pending: Mutex<Option<String>>,
}

impl State {
    pub fn new(mock: bool) -> Self {
        State { mock, last: Mutex::new(None), checking: AtomicBool::new(false), mock_release: Mutex::new(None), mock_pending: Mutex::new(None) }
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// The tag this build was released as, if it was.
fn release(st: &State) -> String {
    if st.mock {
        return st.mock_release.lock().unwrap().clone().unwrap_or_else(|| format!("v{}", env!("CARGO_PKG_VERSION")));
    }
    option_env!("SM_RELEASE").unwrap_or("").trim().to_string()
}

fn channel(tag: &str) -> &'static str {
    if tag.starts_with("nodes-v") { "nodes" } else { "main" }
}

/// A tag's place in its channel: vX.Y.Z or nodes-vX.Y.Z-N, as ([X, Y, Z], N).
pub fn tag_key(tag: &str) -> Option<(Vec<u64>, u64)> {
    let rest = tag.strip_prefix("nodes-").unwrap_or(tag).strip_prefix('v')?;
    let (ver, build) = match rest.split_once('-') {
        Some((v, b)) => (v, b.parse().ok()?),
        None => (rest, 0),
    };
    let parts: Vec<u64> = ver.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    (parts.len() == 3).then_some((parts, build))
}

fn asset() -> String {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        _ => "x86_64",
    };
    format!("server-manager-linux-{arch}.tar.gz")
}

/// The newest release on `chan` with `asset`, from GitHub's list of releases (newest first).
pub fn pick(releases: &Value, chan: &str, asset: &str) -> Option<(String, String, i64)> {
    releases
        .as_array()?
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false))
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?;
            if channel(tag) != chan || (chan == "main" && r["prerelease"].as_bool().unwrap_or(false)) {
                return None;
            }
            let key = tag_key(tag)?;
            let has = r["assets"].as_array()?.iter().any(|a| a["name"].as_str() == Some(asset));
            has.then(|| (key, tag.to_string(), r["html_url"].as_str().unwrap_or("").to_string(), published(r)))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, t, u, p)| (t, u, p))
}

/// `published_at` (2026-12-10T20:31:05Z) as unix seconds.
fn published(r: &Value) -> i64 {
    let s = r["published_at"].as_str().unwrap_or("");
    let n = |a: usize, b: usize| s.get(a..b).and_then(|x| x.parse::<i64>().ok());
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(se)) = (n(0, 4), n(5, 7), n(8, 10), n(11, 13), n(14, 16), n(17, 19)) else { return 0 };
    // Days since 1970-01-01 (civil calendar).
    let (y2, m2) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + h * 3600 + mi * 60 + se
}

async fn github(url: &str) -> Result<Value> {
    let o = Command::new("curl")
        .args(["--proto", "=https", "--tlsv1.2", "-fsSL", "--max-time", "20", "-H", "Accept: application/vnd.github+json", "-H", "User-Agent: server-manager", url])
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .context("running curl")?;
    if !o.status.success() {
        bail!("{}", String::from_utf8_lossy(&o.stderr).trim().trim_start_matches("curl: "));
    }
    serde_json::from_slice(&o.stdout).context("GitHub's answer isn't JSON")
}

async fn check(st: &State, tag: &str) -> Check {
    if st.mock {
        let next = tag_key(&format!("v{}", env!("CARGO_PKG_VERSION"))).map(|(v, _)| format!("v{}.{}.0", v[0], v[1] + 1)).unwrap_or_default();
        return Check { url: format!("https://github.com/{REPO}/releases/tag/{next}"), latest: next, published: now() - 3 * 3600, error: String::new(), at: now() };
    }
    let r = github(&format!("https://api.github.com/repos/{REPO}/releases?per_page=50")).await;
    let mut c = Check { at: now(), ..Default::default() };
    match r {
        Ok(v) => match pick(&v, channel(tag), &asset()) {
            Some((t, u, p)) => (c.latest, c.url, c.published) = (t, u, p),
            None => c.error = format!("no {} release with {} yet", channel(tag), asset()),
        },
        Err(e) => c.error = format!("couldn't reach GitHub: {e:#}"),
    }
    c
}

/// The version, and the last check (a new one in the background when it's due; now with `force`).
pub async fn status(st: &'static State, sw: &'static software::State, force: bool) -> SelfUpdate {
    if st.mock
        && software::job(sw).is_some_and(|j| !j.running && j.ok == Some(true) && j.title.starts_with(TITLE))
        && let Some(t) = st.mock_pending.lock().unwrap().take()
    {
        *st.mock_release.lock().unwrap() = Some(t);
    }
    let tag = release(st);
    let mut u = SelfUpdate { version: env!("CARGO_PKG_VERSION").into(), release: tag.clone(), ..Default::default() };
    if tag.is_empty() {
        return u;
    }
    u.channel = channel(&tag).into();
    u.job = software::job(sw).filter(|j| j.title.starts_with(TITLE));
    // A finished install whose release isn't the running one: the agent wasn't restarted.
    if let Some(j) = &u.job
        && !j.running
        && j.ok == Some(true)
        && let Some(t) = j.title.strip_prefix(&format!("{TITLE} to "))
        && tag_key(t).is_some()
        && t != tag
    {
        u.installed_not_running = t.to_string();
    }
    let last = st.last.lock().unwrap().clone();
    let due = match &last {
        None => true,
        Some((t, c)) => t.elapsed() > if c.error.is_empty() { EVERY } else { RETRY },
    };
    let last = if force {
        let c = check(st, &tag).await;
        *st.last.lock().unwrap() = Some((Instant::now(), c.clone()));
        Some(c)
    } else {
        // A due check is waited for, so a page opened after a quiet spell shows the real
        // state at once (the agent only asks GitHub when a page asks it). Requests arriving
        // while one check runs get the last answer.
        if due && !st.checking.swap(true, Ordering::SeqCst) {
            let c = check(st, &tag).await;
            *st.last.lock().unwrap() = Some((Instant::now(), c.clone()));
            st.checking.store(false, Ordering::SeqCst);
            Some(c)
        } else {
            last.map(|l| l.1)
        }
    };
    if let Some(c) = last {
        u.available = !c.latest.is_empty() && tag_key(&c.latest) > tag_key(&tag);
        (u.latest, u.latest_url, u.published, u.checked, u.error) = (c.latest, c.url, c.published, c.at, c.error);
    }
    u
}

/// Install `tag`: the newest release the last check found.
pub async fn install(st: &'static State, sw: &'static software::State, tag: &str) -> Result<String> {
    let current = release(st);
    if current.is_empty() {
        bail!("this Server Manager was built from source; update it the way it was installed");
    }
    let latest = st.last.lock().unwrap().as_ref().map(|l| l.1.latest.clone()).unwrap_or_default();
    if tag.is_empty() || tag != latest {
        bail!("{tag} isn't the newest release found; check again first");
    }
    if tag_key(tag) <= tag_key(&current) {
        bail!("{current} is already the newest release");
    }
    let asset = asset();
    let base = format!("https://github.com/{REPO}/releases/download/{tag}");
    let get = |file: &str| -> Vec<String> {
        ["curl", "--proto", "=https", "--tlsv1.2", "-fsSL", "-o", &format!("{DIR}/{file}"), &format!("{base}/{file}")].map(String::from).to_vec()
    };
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let cmds = vec![
        v(&["rm", "-rf", DIR]),
        v(&["mkdir", "-p", DIR]),
        get(&asset),
        get(&format!("{asset}.sha256")),
        v(&["sh", "-c", &format!("cd {DIR} && sha256sum -c {asset}.sha256")]),
        v(&["tar", "-xzf", &format!("{DIR}/{asset}"), "-C", DIR]),
        v(&["env", &format!("BIN={DIR}/server-manager"), "bash", &format!("{DIR}/server-manager/packaging/install-root.sh")]),
        v(&["rm", "-rf", DIR]),
    ];
    let r = software::start(sw, &format!("{TITLE} to {tag}"), cmds).await;
    if st.mock && r.is_ok() {
        *st.mock_pending.lock().unwrap() = Some(tag.to_string());
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tags_order() {
        assert!(tag_key("v0.5.0") > tag_key("v0.4.9"));
        assert!(tag_key("v0.10.0") > tag_key("v0.9.9"));
        assert!(tag_key("nodes-v0.4.9-2") > tag_key("nodes-v0.4.9-1"));
        assert!(tag_key("nodes-v0.5.0-1") > tag_key("nodes-v0.4.9-12"));
        assert_eq!(tag_key("v1.2"), None);
        assert_eq!(tag_key("latest"), None);
        assert_eq!(channel("nodes-v0.4.9-1"), "nodes");
        assert_eq!(channel("v0.4.9"), "main");
    }

    #[test]
    fn picks_the_newest_on_the_channel() {
        let a = "server-manager-linux-x86_64.tar.gz";
        let rel = |tag: &str, pre: bool, assets: &[&str]| json!({"tag_name": tag, "prerelease": pre, "draft": false, "html_url": format!("https://github.com/x/releases/tag/{tag}"), "published_at": "2026-12-10T20:31:05Z", "assets": assets.iter().map(|n| json!({"name": n})).collect::<Vec<_>>()});
        let list = json!([
            rel("nodes-v0.4.9-2", true, &[a]),
            rel("v0.5.0", false, &["server-manager-linux-aarch64.tar.gz"]),
            rel("v0.4.10", false, &[a]),
            rel("nodes-v0.4.9-10", true, &[a]),
            rel("v0.4.9", false, &[a]),
        ]);
        assert_eq!(pick(&list, "main", a).map(|p| p.0), Some("v0.4.10".into()));
        assert_eq!(pick(&list, "nodes", a).map(|p| p.0), Some("nodes-v0.4.9-10".into()));
        assert_eq!(pick(&list, "main", "server-manager-linux-aarch64.tar.gz").map(|p| p.0), Some("v0.5.0".into()));
        assert_eq!(pick(&list, "main", a).map(|p| p.2), Some(1_796_934_665));
    }
}
