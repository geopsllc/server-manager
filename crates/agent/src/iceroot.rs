//! Heartwood (IceRoot) nodes: live status of every node on this host, and the
//! node tool, root-control: a git clone in each node account's ~/root-control,
//! installed and updated from GitHub, and run as that account in a systemd
//! unit, answering yes to its questions (the page asked them first).
//!
//! Status comes from the host itself: the node's local API (sync, finality,
//! validator ranking), the account's systemd (unit state), the units' cgroups
//! (CPU, memory), established P2P connections and `heartwood doctor`. Only the
//! validator's produced/missed counts come from the public indexer. Slow parts
//! (doctor, data size, indexer) refresh in the background; a status request
//! never waits on them.

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use proto::{IceChain, IceDoctor, IceJob, IceLogLine, IceNode, IceOverview, IceStep, IceTbw, IceTbwSettings, IceTbwStatus, IceUnit, IceUpdates, IceValidator, IceVersion};
use serde_json::{Value, json};
use tokio::process::Command;

use crate::software;

/// root-control lives in each node account's home, cloned from here.
pub const TOOL_URL: &str = "https://github.com/geopsllc/root-control";
const TOOL_DIR: &str = "root-control";
/// Where earlier agents wrote their bundled copy; removed at start.
const OLD_COPIES: &[&str] = &["/run/server-manager/root-control", "/run/server-manager/iceroot-node"];
/// Commands the tool needs (command, apt package).
const NEEDS: &[(&str, &str)] = &[("git", "git"), ("curl", "curl"), ("tar", "tar"), ("sha256sum", "coreutils"), ("jq", "jq"), ("gpg", "gnupg")];
/// The tool's commands the pane may run.
const COMMANDS: &[&str] = &[
    "check",
    "install-relay",
    "install-forger-host",
    "node-id",
    "allow-forger",
    "consensus-key",
    "keys",
    "configure-forger",
    "forger-enable",
    "status",
    "log-level",
    "start",
    "stop",
    "restart",
    "update",
    "backup",
    "fix-perms",
    "doctor",
    "doctor-ignore",
];
const ROLES: &[&str] = &["relay", "forger"];
const DOCTOR_EVERY: Duration = Duration::from_secs(600);
/// How much later than due the doctor and root-tbw's status may be before they count as old
/// (the doctor takes its time).
const DOCTOR_GRACE: Duration = Duration::from_secs(120);
const TBW_GRACE: Duration = Duration::from_secs(30);
const SIZE_EVERY: Duration = Duration::from_secs(600);
const VALIDATOR_EVERY: Duration = Duration::from_secs(20);
const RELIABILITY_EVERY: Duration = Duration::from_secs(300);
/// After a failed indexer check, try again sooner than RELIABILITY_EVERY.
const RELIABILITY_RETRY: Duration = Duration::from_secs(60);
const NO_INDEXER: &str = "the indexer doesn't answer";
/// `root-control update` asks GitHub: root-control's repository and Heartwood's releases.
const UPDATES_EVERY: Duration = Duration::from_secs(1800);

struct Net {
    name: &'static str,
    api_port: u16,
    p2p_port: u16,
    chain_id: u64,
    genesis: &'static str,
    public_api: &'static str,
    indexer: &'static str,
}

const NETS: &[Net] = &[Net {
    name: "testnet",
    api_port: 17669,
    p2p_port: 17668,
    chain_id: 17668,
    genesis: "355df584875be7a1f2d5c581afc3e6cb161e70fc9ea114922336139c16a9f454",
    public_api: "https://api-testnet.iceroot.com/api",
    indexer: "https://api-testnet.iceroot.com/indexer/api",
}];

fn net(name: &str) -> Option<&'static Net> {
    NETS.iter().find(|n| n.name == name)
}

/// A root-tbw status read: when (monotonic, unix seconds), the status, or why there's none.
type TbwRead = (Instant, i64, Option<IceTbwStatus>, String);

#[derive(Default)]
struct Slow {
    version: Option<(SystemTime, String)>,
    size: Option<(Instant, u64)>,
    doctor: Option<(Instant, IceDoctor)>,
    /// The doctor's last run gave no report: nothing to wait for.
    no_doctor: bool,
    validator: Option<(Instant, Option<IceValidator>, String)>,
    reliability: Option<(Instant, String, Option<u64>, Option<u64>, String)>,
    /// When `root-control update` last ran (wall clock, to compare with job logs), and its report.
    updates: Option<(SystemTime, IceUpdates)>,
}

pub struct State {
    mock: bool,
    cpu: Mutex<HashMap<String, (Instant, u64)>>,
    slow: Mutex<HashMap<String, Slow>>,
    busy: Mutex<HashSet<String>>,
    /// Job logs: <dir>/<user>-<network>.log.
    jobs_dir: PathBuf,
    firewall: Mutex<Option<(Instant, String)>>,
    /// root-tbw status per account: when read, the status, or why there's none.
    tbw: Mutex<HashMap<String, TbwRead>>,
    /// root-tbw's update check per account (wall clock, to compare with job logs).
    tbw_upd: Mutex<HashMap<String, (SystemTime, TbwUpd)>>,
    /// Preview: jobs that "run" for a while (key -> started, args).
    pub mock_jobs: Mutex<HashMap<String, (Instant, i64, Vec<String>)>>,
    /// Preview: every job started (when, arguments), so updates stay done after a dismiss.
    pub mock_ran: Mutex<Vec<(Instant, Vec<String>)>>,
    /// Preview: root-tbw's settings.
    pub mock_tbw: Mutex<IceTbwSettings>,
}

impl State {
    pub fn new(mock: bool, state_dir: Option<&Path>) -> Self {
        let jobs_dir = state_dir.map(|d| d.join("iceroot")).unwrap_or_else(|| std::env::temp_dir().join("server-manager-mock-iceroot"));
        if !mock {
            for f in OLD_COPIES {
                let _ = std::fs::remove_file(f);
            }
        }
        State { mock, cpu: Default::default(), slow: Default::default(), busy: Default::default(), jobs_dir, firewall: Default::default(), tbw: Default::default(), tbw_upd: Default::default(), mock_jobs: Default::default(), mock_ran: Default::default(), mock_tbw: Mutex::new(crate::mock_iceroot::tbw_settings()) }
    }
}

#[derive(Clone, Debug)]
pub struct Account {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub home: PathBuf,
    shell: String,
}

fn accounts() -> Vec<Account> {
    std::fs::read_to_string("/etc/passwd")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            if f.len() < 7 {
                return None;
            }
            Some(Account { name: f[0].into(), uid: f[2].parse().ok()?, gid: f[3].parse().ok()?, home: PathBuf::from(f[5]), shell: f[6].into() })
        })
        .collect()
}

/// Regular accounts with a login shell: where a node can live.
pub(crate) fn candidates() -> Vec<Account> {
    accounts()
        .into_iter()
        .filter(|a| (1000..60000).contains(&a.uid) && !a.shell.ends_with("nologin") && !a.shell.ends_with("false") && a.home.starts_with("/"))
        .collect()
}

pub(crate) fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn conf_dir(a: &Account, net: &str) -> PathBuf {
    a.home.join(".config/heartwood").join(net)
}
fn data_dir(a: &Account, net: &str) -> PathBuf {
    a.home.join(".local/share/heartwood").join(net)
}
fn binary(a: &Account) -> PathBuf {
    a.home.join(".local/bin/heartwood")
}
fn state_file(a: &Account, net: &str) -> PathBuf {
    a.home.join(".config/root-control").join(format!("{net}.env"))
}
/// The account's root-control script.
fn tool_path(a: &Account) -> PathBuf {
    a.home.join(TOOL_DIR).join("root-control")
}
/// Its TOOL_VERSION, or "" when it isn't installed.
fn tool_version(a: &Account) -> String {
    let text = std::fs::read_to_string(tool_path(a)).unwrap_or_default();
    text.lines().find_map(|l| l.strip_prefix("TOOL_VERSION=")).map(|v| v.trim().trim_matches(['"', '\'']).to_string()).unwrap_or_default()
}
/// Whether it has `restart safe` (its version number doesn't tell).
fn safe_restart(a: &Account) -> bool {
    std::fs::read_to_string(tool_path(a)).is_ok_and(|t| t.contains("\ncmd_restart_safe()"))
}
fn unit_name(net: &str, role: &str) -> String {
    format!("heartwood-{net}-{role}.service")
}

/// Where the accounts' nodes are: a Heartwood config or the tool's state for that network.
fn nodes_here() -> Vec<(Account, &'static Net)> {
    let mut out = vec![];
    for a in candidates() {
        for n in NETS {
            if conf_dir(&a, n.name).is_dir() || state_file(&a, n.name).is_file() {
                out.push((a.clone(), n));
            }
        }
    }
    out
}

fn state_get(text: &str, key: &str) -> String {
    text.lines().rev().find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('='))).unwrap_or("").to_string()
}

pub(crate) fn runuser() -> &'static str {
    if Path::new("/usr/sbin/runuser").exists() { "/usr/sbin/runuser" } else { "/sbin/runuser" }
}

/// The account's environment: its own systemd and bus, ~/.local/bin first.
pub(crate) fn user_env(a: &Account, net: &str) -> Vec<String> {
    let run = format!("/run/user/{}", a.uid);
    let home = a.home.display().to_string();
    vec![
        format!("HOME={home}"),
        format!("USER={}", a.name),
        format!("LOGNAME={}", a.name),
        "SHELL=/bin/bash".into(),
        format!("PATH={home}/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"),
        "LANG=C.UTF-8".into(),
        format!("XDG_RUNTIME_DIR={run}"),
        format!("DBUS_SESSION_BUS_ADDRESS=unix:path={run}/bus"),
        format!("ROOT_CONTROL_NETWORK={net}"),
    ]
}

/// A program run as the account (never as root), with its environment.
pub(crate) fn as_user(a: &Account, net: &str, prog: &str, args: &[&str]) -> std::process::Command {
    let mut c = std::process::Command::new(runuser());
    c.args(["-u", &a.name, "--", "/usr/bin/env", "-i"]).args(user_env(a, net)).arg(prog).args(args).current_dir(&a.home).env_clear();
    c
}

pub(crate) async fn output(c: std::process::Command, timeout: Duration) -> Result<std::process::Output> {
    let mut c = Command::from(c);
    c.kill_on_drop(true).stdin(std::process::Stdio::null());
    Ok(tokio::time::timeout(timeout, c.output()).await.context("timed out")??)
}

// ---------- overview ----------

pub async fn overview(st: &'static State, sw: &'static software::State) -> IceOverview {
    let job = software::job(sw).filter(|j| j.title.contains("node tools"));
    if st.mock {
        return crate::mock_iceroot::overview(st, job);
    }
    let mut o = IceOverview {
        networks: NETS.iter().map(|n| n.name.to_string()).collect(),
        accounts: candidates().into_iter().map(|a| a.name).collect(),
        missing_tools: missing_tools(),
        job,
        tool_users: candidates().into_iter().filter(|a| tool_path(a).is_file()).map(|a| a.name).collect(),
        jobs: jobs(st).await,
        tbw: tbw_all(st).await,
        ..Default::default()
    };
    let fw = firewall_status(st).await;
    for (a, n) in nodes_here() {
        let mut nd = node(st, &a, n).await;
        nd.p2p_port = n.p2p_port;
        nd.firewall = port_state(&fw, n.p2p_port);
        o.nodes.push(nd);
    }
    o
}

// ---------- firewall (read only) ----------

/// `ufw status`, cached for a minute: "" when there is no ufw.
async fn firewall_status(st: &State) -> String {
    if let Some((t, s)) = st.firewall.lock().unwrap().clone() {
        if t.elapsed() < Duration::from_secs(60) {
            return s;
        }
    }
    let s = if Path::new("/usr/sbin/ufw").exists() {
        let mut c = std::process::Command::new("/usr/sbin/ufw");
        c.arg("status");
        output(c, Duration::from_secs(10)).await.map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default()
    } else {
        String::new()
    };
    *st.firewall.lock().unwrap() = Some((Instant::now(), s.clone()));
    s
}

/// open | closed | inactive | none, for one TCP port.
pub fn port_state(status: &str, port: u16) -> String {
    if status.trim().is_empty() {
        return "none".into();
    }
    if !status.lines().any(|l| l.trim() == "Status: active") {
        return "inactive".into();
    }
    let open = status.lines().any(|l| {
        let mut f = l.split_whitespace();
        let to = f.next().unwrap_or("");
        let action = f.next().unwrap_or("");
        (to == port.to_string() || to == format!("{port}/tcp")) && action == "ALLOW"
    });
    if open { "open" } else { "closed" }.into()
}

fn missing_tools() -> Vec<String> {
    let path = ["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin"];
    NEEDS.iter().filter(|(c, _)| !path.iter().any(|d| Path::new(d).join(c).exists())).map(|(c, _)| c.to_string()).collect()
}

async fn node(st: &'static State, a: &Account, n: &'static Net) -> IceNode {
    let key = format!("{}/{}", a.name, n.name);
    let conf = conf_dir(a, n.name);
    let state = std::fs::read_to_string(state_file(a, n.name)).unwrap_or_default();
    let mut nd = IceNode {
        user: a.name.clone(),
        network: n.name.into(),
        role: state_get(&state, "ROLE"),
        address: state_get(&state, "VALIDATOR_ADDRESS"),
        binary: binary(a).exists(),
        linger: Path::new("/var/lib/systemd/linger").join(&a.name).exists(),
        node_key: conf.join("node-key.json").exists(),
        consensus_key: std::fs::read_dir(&conf).into_iter().flatten().flatten().any(|e| e.file_name().to_string_lossy().starts_with("consensus")),
        forger_config: conf.join("validators.json").exists(),
        signing_record: signing_record(&data_dir(a, n.name)),
        forger_service: forger_service(a, n.name),
        forger_relays: forger_relays(&conf),
        tool: tool_version(a),
        safe_restart: safe_restart(a),
        ..Default::default()
    };
    nd.version = version(st, &key, a, n).await;
    nd.units = units(a, n).await;
    let (cpu, mem) = usage(st, &key, a, &nd.units);
    (nd.cpu, nd.mem) = (cpu, mem);
    let (pi, po) = peers(n.p2p_port);
    (nd.peers_in, nd.peers_out) = (pi, po);
    let data = data_dir(a, n.name);
    let (total, free) = space(if data.exists() { &data } else { &a.home });
    (nd.disk_total, nd.disk_free) = (total, free);
    let local = format!("http://127.0.0.1:{}/api", n.api_port);
    match chain(&local, n).await {
        Ok(c) => nd.chain = Some(c),
        Err(e) => nd.chain_error = if nd.node_key { format!("{e:#}") } else { String::new() },
    }
    // Validator facts: the local relay when it answers, else the public one (forger-only host).
    if !nd.address.is_empty() {
        let base = if nd.chain.is_some() { local } else { n.public_api.to_string() };
        let fresh = st.slow.lock().unwrap().get(&key).and_then(|s| s.validator.clone()).filter(|v| v.0.elapsed() < VALIDATOR_EVERY);
        let (v, e) = match fresh {
            Some((_, v, e)) => (v, e),
            None => {
                let r = validator(&base, n, &nd.address, &conf).await;
                let (v, e) = match r {
                    Ok(v) => (v, String::new()),
                    Err(e) => (None, format!("{e:#}")),
                };
                st.slow.lock().unwrap().entry(key.clone()).or_default().validator = Some((Instant::now(), v.clone(), e.clone()));
                (v, e)
            }
        };
        nd.validator = v;
        nd.validator_error = e;
        if let Some(v) = nd.validator.as_mut() {
            let rel = st.slow.lock().unwrap().get(&key).and_then(|s| s.reliability.clone());
            if let Some((_, name, p, m, note)) = rel.as_ref().filter(|r| r.1 == v.name) {
                let _ = name;
                (v.produced_30d, v.missed_30d, v.reliability_note) = (*p, *m, note.clone());
            }
            if rel.as_ref().is_none_or(|r| r.0.elapsed() > RELIABILITY_EVERY || r.1 != v.name) {
                spawn_once(st, format!("{key}/rel"), {
                    let (name, key) = (v.name.clone(), key.clone());
                    async move {
                        let (p, m, note) = reliability(n, &name).await;
                        let mut slow = st.slow.lock().unwrap();
                        let e = slow.entry(key).or_default();
                        // No answer: keep the last figures, and ask again in a minute.
                        let retry = Instant::now().checked_sub(RELIABILITY_EVERY - RELIABILITY_RETRY).unwrap_or_else(Instant::now);
                        e.reliability = match e.reliability.take() {
                            Some((_, n2, p2, m2, note2)) if note == NO_INDEXER && n2 == name && (p2.is_some() || m2.is_some()) => Some((retry, n2, p2, m2, note2)),
                            _ if note == NO_INDEXER => Some((retry, name, p, m, note)),
                            _ => Some((Instant::now(), name, p, m, note)),
                        };
                    }
                });
            }
        }
    }
    // Slow parts, refreshed in the background.
    {
        let slow = st.slow.lock().unwrap();
        let s = slow.get(&key);
        nd.doctor = s.and_then(|s| s.doctor.as_ref()).map(|d| d.1.clone());
        nd.data_size = s.and_then(|s| s.size).map(|s| s.1);
        if nd.binary && !s.is_some_and(|s| s.no_doctor || s.doctor.as_ref().is_some_and(|d| d.0.elapsed() <= DOCTOR_EVERY + DOCTOR_GRACE)) {
            nd.updating.push("doctor".into());
        }
    }
    let stale_doctor = st.slow.lock().unwrap().get(&key).and_then(|s| s.doctor.as_ref().map(|d| d.0.elapsed())).is_none_or(|e| e > DOCTOR_EVERY);
    if nd.binary && stale_doctor {
        let (a2, key2) = (a.clone(), key.clone());
        spawn_once(st, format!("{key}/doctor"), async move {
            let d = doctor(&a2, n).await;
            let mut slow = st.slow.lock().unwrap();
            let s = slow.entry(key2).or_default();
            s.no_doctor = d.is_none();
            if let Some(d) = d {
                s.doctor = Some((Instant::now(), d));
            }
        });
    }
    nd.updates = updates_for(st, &key, a, n, !nd.tool.is_empty()).await;
    let stale_size = st.slow.lock().unwrap().get(&key).and_then(|s| s.size.map(|s| s.0.elapsed())).is_none_or(|e| e > SIZE_EVERY);
    if stale_size && data.exists() {
        let key2 = key.clone();
        spawn_once(st, format!("{key}/size"), async move {
            let size = tokio::task::spawn_blocking(move || dir_size(&data)).await.unwrap_or(0);
            st.slow.lock().unwrap().entry(key2).or_default().size = Some((Instant::now(), size));
        });
    }
    nd
}

/// Run `f` in the background unless the same job is already running.
fn spawn_once(st: &'static State, id: String, f: impl std::future::Future<Output = ()> + Send + 'static) {
    if !st.busy.lock().unwrap().insert(id.clone()) {
        return;
    }
    tokio::spawn(async move {
        f.await;
        st.busy.lock().unwrap().remove(&id);
    });
}

/// After the tool ran something: read the slow parts again on the next look.
pub fn invalidate(st: &State, user: &str, network: &str) {
    if let Some(s) = st.slow.lock().unwrap().get_mut(&format!("{user}/{network}")) {
        s.doctor = None;
        s.validator = None;
        s.version = None;
    }
}

/// The last `root-control update` report, and a new check in the background when
/// it's older than UPDATES_EVERY or than the node's last job (an update, say).
async fn updates_for(st: &'static State, key: &str, a: &Account, n: &'static Net, installed: bool) -> Option<IceUpdates> {
    if !installed {
        return None;
    }
    let last = st.slow.lock().unwrap().get(key).and_then(|s| s.updates.clone());
    let job_at = std::fs::metadata(job_log(st, &a.name, n.name)).and_then(|m| m.modified()).ok();
    let stale = match &last {
        None => true,
        Some((t, _)) => t.elapsed().map_or(true, |e| e > UPDATES_EVERY) || job_at.is_some_and(|j| j > *t),
    };
    if stale && !unit_running(&job_unit(&a.name, n.name)).await {
        let (a2, key2) = (a.clone(), key.to_string());
        spawn_once(st, format!("{key}/updates"), async move {
            let at = SystemTime::now();
            let u = check_updates(&a2, n).await;
            st.slow.lock().unwrap().entry(key2).or_default().updates = Some((at, u));
        });
    }
    last.map(|l| l.1)
}

/// `root-control update` (check only) as the account.
async fn check_updates(a: &Account, n: &Net) -> IceUpdates {
    let tool = tool_path(a).display().to_string();
    let mut c = as_user(a, n.name, "/bin/bash", &[&tool, "--network", n.name, "update"]);
    c.env("NO_COLOR", "1");
    let mut u = match output(c, Duration::from_secs(120)).await {
        Ok(o) => {
            let text = strip_ansi(&String::from_utf8_lossy(&o.stdout));
            let mut u = parse_updates(&text);
            if !o.status.success() || (u.tool.state.is_empty() && u.heartwood.state.is_empty()) {
                let err = strip_ansi(&String::from_utf8_lossy(&o.stderr));
                let last = |t: &str| t.lines().map(str::trim).rfind(|l| !l.is_empty()).map(str::to_string);
                u.error = last(&err).or_else(|| last(&text)).unwrap_or_else(|| "no versions in its output".into());
            }
            u
        }
        Err(e) => IceUpdates { error: format!("{e:#}"), ..Default::default() },
    };
    u.at = now();
    u
}

/// The version lines of `root-control update`:
/// `    root-control  installed 0.1.0 (0f96bed)   available 0.1.0 (1a2b3c4)   update available: …`
pub fn parse_updates(text: &str) -> IceUpdates {
    let mut u = IceUpdates::default();
    for l in text.lines() {
        let l = l.trim();
        let Some((name, rest)) = l.split_once(char::is_whitespace) else { continue };
        let slot = match name {
            "root-control" => &mut u.tool,
            "heartwood" => &mut u.heartwood,
            _ => continue,
        };
        let Some(rest) = rest.trim_start().strip_prefix("installed ") else { continue };
        let Some((installed, rest)) = rest.split_once(" available ") else { continue };
        // The state is the last column; the version before it may hold a space.
        const STATES: &[&str] = &["update available", "current", "unknown", "not supported", "not installed", "not a git clone", "could not list releases", "could not check"];
        let rest = rest.trim();
        let at = STATES.iter().filter_map(|s| rest.rfind(s).map(|i| (i, *s))).filter(|(i, _)| *i == 0 || rest.as_bytes()[i - 1] == b' ').min_by_key(|(i, _)| *i);
        let (available, state, note) = match at {
            Some((i, s)) => {
                let tail = rest[i..].trim();
                let state = match s {
                    "update available" => "update",
                    "current" | "unknown" => s,
                    // Heartwood older than root-control's oldest supported release.
                    "not supported" => "unsupported",
                    _ => "other",
                };
                (rest[..i].trim(), state, if state == "other" { tail } else { "" })
            }
            None => (rest, "unknown", ""),
        };
        let dash = |v: &str| if v == "-" { String::new() } else { v.to_string() };
        *slot = IceVersion { installed: dash(installed.trim()), available: dash(available), state: state.into(), note: note.into() };
    }
    u
}

async fn version(st: &State, key: &str, a: &Account, n: &Net) -> String {
    let bin = binary(a);
    let Ok(mtime) = std::fs::metadata(&bin).and_then(|m| m.modified()) else { return String::new() };
    if let Some((t, v)) = st.slow.lock().unwrap().get(key).and_then(|s| s.version.clone()) {
        if t == mtime {
            return v;
        }
    }
    let v = match output(as_user(a, n.name, &bin.display().to_string(), &["version"]), Duration::from_secs(10)).await {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().lines().last().unwrap_or("").to_string(),
        _ => String::new(),
    };
    st.slow.lock().unwrap().entry(key.to_string()).or_default().version = Some((mtime, v.clone()));
    v
}

/// The node's units in the account's systemd (nothing when its manager isn't running).
async fn units(a: &Account, n: &Net) -> Vec<IceUnit> {
    if !Path::new(&format!("/run/user/{}/systemd/private", a.uid)).exists() {
        return vec![];
    }
    let names: Vec<String> = ROLES.iter().map(|r| unit_name(n.name, r)).collect();
    let mut c = std::process::Command::new("systemctl");
    c.args(["--user", "-M", &format!("{}@", a.name), "show", "-p", "Id,LoadState,ActiveState,SubState,StateChangeTimestampMonotonic,NRestarts,UnitFileState"]).args(&names);
    let Ok(o) = output(c, Duration::from_secs(5)).await else { return vec![] };
    let text = String::from_utf8_lossy(&o.stdout);
    let up = uptime_us();
    let mut out = vec![];
    for block in text.split("\n\n") {
        let get = |k: &str| block.lines().find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix('='))).unwrap_or("").to_string();
        let id = get("Id");
        let Some(role) = ROLES.iter().find(|r| unit_name(n.name, r) == id) else { continue };
        // A transient or removed unit that isn't loaded, or one never installed.
        if get("LoadState") == "not-found" && get("ActiveState") == "inactive" {
            continue;
        }
        let mono: u64 = get("StateChangeTimestampMonotonic").parse().unwrap_or(0);
        let since = if mono > 0 && up > mono { now() - ((up - mono) / 1_000_000) as i64 } else { 0 };
        out.push(IceUnit {
            role: role.to_string(),
            unit: id,
            active: get("ActiveState"),
            sub: get("SubState"),
            since,
            restarts: get("NRestarts").parse().unwrap_or(0),
            enabled: get("UnitFileState"),
        });
    }
    out
}

pub(crate) fn uptime_us() -> u64 {
    std::fs::read_to_string("/proc/uptime").ok().and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok()).map(|s| (s * 1e6) as u64).unwrap_or(0)
}

/// A unit's memory without the disk cache the kernel gives back when needed (the database's
/// files, mostly), as the Overview counts it.
fn mem_used(current: &str, stat: &str) -> u64 {
    let f = |k: &str| stat.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(' ')?.trim().parse::<u64>().ok()).unwrap_or(0);
    let cache = f("file").saturating_sub(f("shmem")) + f("slab_reclaimable");
    current.trim().parse::<u64>().unwrap_or(0).saturating_sub(cache)
}

/// CPU (% of the whole server, since the last look) and memory of the node's units.
fn usage(st: &State, key: &str, a: &Account, units: &[IceUnit]) -> (f32, u64) {
    let base = PathBuf::from(format!("/sys/fs/cgroup/user.slice/user-{0}.slice/user@{0}.service/app.slice", a.uid));
    let (mut cpu_us, mut mem) = (0u64, 0u64);
    for u in units.iter().filter(|u| u.active == "active") {
        let d = base.join(&u.unit);
        let read = |f: &str| std::fs::read_to_string(d.join(f)).unwrap_or_default();
        mem += mem_used(&read("memory.current"), &read("memory.stat"));
        cpu_us += std::fs::read_to_string(d.join("cpu.stat")).ok().and_then(|s| s.lines().find_map(|l| l.strip_prefix("usage_usec ")?.trim().parse().ok())).unwrap_or(0);
    }
    let now = Instant::now();
    let ncpu = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
    let mut prev = st.cpu.lock().unwrap();
    let pct = match prev.get(key) {
        Some(&(t, u)) if cpu_us >= u && now > t => ((cpu_us - u) as f64 / now.duration_since(t).as_micros() as f64 / ncpu * 100.0) as f32,
        _ => 0.0,
    };
    prev.insert(key.to_string(), (now, cpu_us));
    ((pct * 10.0).round() / 10.0, mem)
}

/// Established P2P connections from other hosts: (inbound, outbound).
pub(crate) fn peers(port: u16) -> (u32, u32) {
    let mut seen = HashSet::new();
    let (mut i, mut o) = (0, 0);
    for f in ["/proc/net/tcp", "/proc/net/tcp6"] {
        for (local, remote) in parse_tcp(&std::fs::read_to_string(f).unwrap_or_default()) {
            if loopback(&remote.0) || !seen.insert((local.clone(), remote.clone())) {
                continue;
            }
            if local.1 == port {
                i += 1;
            } else if remote.1 == port {
                o += 1;
            }
        }
    }
    (i, o)
}

/// ESTABLISHED sockets in /proc/net/tcp{,6}: ((local addr hex, port), (remote addr hex, port)).
fn parse_tcp(text: &str) -> Vec<((String, u16), (String, u16))> {
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 4 || f[3] != "01" {
                return None;
            }
            let ep = |s: &str| -> Option<(String, u16)> {
                let (a, p) = s.split_once(':')?;
                Some((a.to_string(), u16::from_str_radix(p, 16).ok()?))
            };
            Some((ep(f[1])?, ep(f[2])?))
        })
        .collect()
}

/// 127.x, ::1 and ::ffff:127.x in /proc/net's little-endian hex.
fn loopback(hex: &str) -> bool {
    match hex.len() {
        8 => hex.ends_with("7F"),
        32 => hex == "00000000000000000000000001000000" || (hex.starts_with("0000000000000000FFFF0000") && hex.ends_with("7F")),
        _ => false,
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn space(p: &Path) -> (u64, u64) {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else { return (0, 0) };
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return (0, 0);
    }
    (s.f_blocks as u64 * s.f_frsize as u64, s.f_bavail as u64 * s.f_frsize as u64)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn space(_: &Path) -> (u64, u64) {
    (0, 0)
}

pub(crate) fn dir_size(p: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let mut total = 0;
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                stack.push(e.path());
            } else {
                total += m.blocks() * 512;
            }
        }
    }
    total
}

/// The forger's unit as root-control installed it: "", "never-signed" or "installed".
fn forger_service(a: &Account, net: &str) -> String {
    match std::fs::read_to_string(a.home.join(".config/systemd/user").join(unit_name(net, "forger"))) {
        Ok(t) if t.contains("--never-signed") => "never-signed".into(),
        Ok(_) => "installed".into(),
        Err(_) => String::new(),
    }
}

/// none | present | signed, like the tool's `status`.
fn signing_record(data: &Path) -> String {
    let mut state = "none";
    for sub in ["signing-record-by-validator", "signing-record-by-key"] {
        for e in std::fs::read_dir(data.join("forger").join(sub)).into_iter().flatten().flatten() {
            if !e.file_name().to_string_lossy().ends_with(".json") {
                continue;
            }
            state = "present";
            let v: Value = std::fs::read_to_string(e.path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
            let h = ["height", "maxHeightPreviouslyForged", "maxHeightPrevoted"].iter().filter_map(|k| v[*k].as_u64()).max().unwrap_or(0);
            if h > 0 {
                return "signed".into();
            }
        }
    }
    state.into()
}

fn forger_relays(conf: &Path) -> Vec<String> {
    let v: Value = std::fs::read_to_string(conf.join("app.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    v["forger"]["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["package"] == "heartwood-forger")
        .flat_map(|p| p["options"]["relays"].as_array().cloned().unwrap_or_default())
        .filter_map(|r| Some(format!("{}:{}", r["address"].as_str().or(r["ip"].as_str())?, r["port"].as_u64().unwrap_or(0))))
        .collect()
}

// ---------- node API ----------

async fn post(url: &str, n: &Net, body: Value) -> Result<Value> {
    let mut b = json!({"network_identifier": {"blockchain": "iceroot", "network": n.name}});
    if let (Some(o), Some(extra)) = (b.as_object_mut(), body.as_object()) {
        o.extend(extra.clone());
    }
    let mut c = std::process::Command::new("/usr/bin/curl");
    c.args(["-sS", "--max-time", "4", "-X", "POST", "-H", "Content-Type: application/json", "--data-binary", "@-", "-w", "\n%{http_code}", url]);
    let mut c = Command::from(c);
    c.kill_on_drop(true).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = c.spawn().context("running curl")?;
    if let Some(mut i) = child.stdin.take() {
        use tokio::io::AsyncWriteExt;
        i.write_all(b.to_string().as_bytes()).await?;
    }
    let o = tokio::time::timeout(Duration::from_secs(6), child.wait_with_output()).await.context("timed out")??;
    if !o.status.success() {
        let e = String::from_utf8_lossy(&o.stderr);
        bail!("{}", e.trim().trim_start_matches("curl: ").split(") ").last().unwrap_or("no answer"));
    }
    let text = String::from_utf8_lossy(&o.stdout);
    let (body, code) = text.rsplit_once('\n').unwrap_or((&text, ""));
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if code != "200" {
        bail!("{}", v["message"].as_str().map(str::to_string).unwrap_or_else(|| format!("HTTP {code}")));
    }
    Ok(v)
}

async fn chain(base: &str, n: &Net) -> Result<IceChain> {
    let v = post(&format!("{base}/network/status"), n, json!({})).await.context("the node API doesn't answer")?;
    Ok(parse_chain(&v, n))
}

fn parse_chain(v: &Value, n: &Net) -> IceChain {
    let m = &v["metadata"];
    let ss = &v["sync_status"];
    IceChain {
        height: v["current_block_identifier"]["index"].as_u64().or(ss["current_index"].as_u64()).unwrap_or(0),
        target: ss["target_index"].as_u64().unwrap_or(0),
        stage: ss["stage"].as_str().unwrap_or("").into(),
        synced: ss["synced"].as_bool().unwrap_or(false),
        finalized: m["finalized_height"].as_u64().unwrap_or(0),
        round: m["round"].as_u64().unwrap_or(0),
        seats: m["seats"].as_u64().unwrap_or(0) as u32,
        chain_id: m["chain_id"].as_u64().unwrap_or(0),
        genesis_ok: v["genesis_block_identifier"]["hash"] == n.genesis && m["chain_id"].as_u64() == Some(n.chain_id),
        block_time: v["current_block_timestamp"].as_i64().unwrap_or(0) / 1000,
        software_version: m["software_version"].as_str().unwrap_or("").into(),
        protocol_version: m["protocol_version"].as_u64().unwrap_or(0) as u32,
        unknown_activation: serde_json::from_value(m["unknown_activation"].clone()).ok().flatten(),
    }
}

async fn validator(base: &str, n: &Net, address: &str, conf: &Path) -> Result<Option<IceValidator>> {
    let acct = post(&format!("{base}/account/details"), n, json!({"account_identifier": {"address": address}})).await?;
    let Some(name) = acct["validator"]["name"].as_str().filter(|s| !s.is_empty()) else { return Ok(None) };
    let v = post(&format!("{base}/validator"), n, json!({"validator_identifier": {"name": name}})).await?;
    let fin = post(&format!("{base}/finality/validator"), n, json!({"validator_identifier": {"name": name}})).await.unwrap_or_default();
    let mut out = parse_validator(&v["validator"], &fin);
    if !out.consensus_key.is_empty() {
        let cfg = std::fs::read_to_string(conf.join("validators.json")).unwrap_or_default();
        out.key_match = (!cfg.is_empty() && cfg.contains(&out.consensus_key)).then_some(true);
    }
    Ok(Some(out))
}

fn parse_validator(v: &Value, fin: &Value) -> IceValidator {
    let r = &v["ranking"];
    IceValidator {
        name: v["name"].as_str().unwrap_or("").into(),
        status: v["status"].as_str().unwrap_or("").into(),
        rank: r["rank"].as_u64().unwrap_or(0) as u32,
        seated: fin["seated"].as_bool().or(r["seated"].as_bool()).unwrap_or(false),
        eligible: fin["eligible"].as_bool(),
        jailed: fin.get("jailed").filter(|j| !j.is_null()).map(|j| j.as_str().map(str::to_string).unwrap_or_else(|| j.to_string())),
        vote_weight: v["ranking"]["vote_weight"].as_str().unwrap_or("0").into(),
        voters: r["voters"].as_u64().unwrap_or(0) as u32,
        registration_height: v["registration_height"].as_u64().unwrap_or(0),
        consensus_key: v["keys"]["consensus"]["key_id"].as_str().unwrap_or("").into(),
        ..Default::default()
    }
}

/// A heavy read: the indexer serves one per client and two in all, and answers 503
/// "unavailable" (retriable) over that. So one at a time here, and a few tries.
async fn reliability(n: &Net, name: &str) -> (Option<u64>, Option<u64>, String) {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let mut v = None;
    for i in 0..4 {
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        if let Ok(x) = post(&format!("{}/validator/reliability", n.indexer), n, json!({"validator_identifier": {"name": name}})).await {
            v = Some(x);
            break;
        }
    }
    let Some(v) = v else {
        return (None, None, NO_INDEXER.into());
    };
    let w = v["windows"].as_array().and_then(|w| w.iter().find(|w| w["days"] == 30)).cloned().unwrap_or_default();
    let note = w["reason"].as_str().unwrap_or("").replace('_', " ");
    (w["produced"].as_u64(), w["missed"].as_u64(), note)
}

async fn doctor(a: &Account, n: &Net) -> Option<IceDoctor> {
    let bin = binary(a).display().to_string();
    let o = output(as_user(a, n.name, &bin, &["doctor", "--network", n.name, "--json"]), Duration::from_secs(120)).await.ok()?;
    let hide = state_get(&std::fs::read_to_string(state_file(a, n.name)).unwrap_or_default(), "DOCTOR_IGNORE");
    if let Some(d) = doctor_brief(&o.stdout, &hide) {
        return Some(d);
    }
    // A doctor without --json: its text report.
    let o = output(as_user(a, n.name, &bin, &["doctor", "--network", n.name]), Duration::from_secs(120)).await.ok()?;
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    Some(parse_doctor(&text, o.status.code().unwrap_or(2)))
}

/// The doctor in brief from its JSON report, as `root-control status` shows it: failures always,
/// warnings unless their check is in the node's hide list (`root-control doctor-ignore`, kept as
/// DOCTOR_IGNORE), and no unknowns: most are checks the doctor can't run as the node's user.
fn doctor_brief(json: &[u8], hide: &str) -> Option<IceDoctor> {
    let v: Value = serde_json::from_slice(json).ok()?;
    let findings = v.get("findings")?.as_array()?;
    let hide: Vec<&str> = hide.split(',').map(str::trim).filter(|h| !h.is_empty()).collect();
    let (mut fail, mut warn, mut pass, mut lines, mut hidden) = (0, 0, 0, vec![], vec![]);
    for f in findings {
        let (id, status) = (f["id"].as_str().unwrap_or(""), f["status"].as_str().unwrap_or(""));
        let advice = f["advice"].as_str().unwrap_or("");
        match status {
            "pass" => pass += 1,
            "fail" => {
                fail += 1;
                lines.push(format!("FAIL  {id}  {advice}"));
            }
            "warn" if hide.contains(&id) => {
                if !hidden.contains(&id) {
                    hidden.push(id);
                }
            }
            "warn" => {
                warn += 1;
                lines.push(format!("WARN  {id}  {advice}"));
            }
            _ => {}
        }
    }
    let mut summary = format!("{pass} pass, {warn} warn, {fail} fail");
    if !hidden.is_empty() {
        summary += &format!("; hidden: {}", hidden.join(", "));
    }
    lines.truncate(30);
    Some(IceDoctor { at: now(), code: if fail > 0 { 2 } else if warn > 0 { 1 } else { 0 }, summary, lines })
}

fn parse_doctor(text: &str, code: i32) -> IceDoctor {
    let clean = strip_ansi(text);
    IceDoctor {
        at: now(),
        code,
        summary: clean.lines().find_map(|l| l.trim().strip_prefix("Summary:")).unwrap_or("").trim().to_string(),
        lines: clean.lines().map(str::trim).filter(|l| l.starts_with("FAIL") || l.starts_with("WARN")).take(30).map(str::to_string).collect(),
    }
}

pub(crate) use crate::joblog::strip_ansi;

// ---------- running the tool ----------

/// Checks a command line for the tool: a known command, plain arguments.
pub fn check_args(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("tbw-install") => {
            let [_, name, api, keep] = args else { bail!("tbw-install takes the validator name, the API (or -) and the keep address (or -)") };
            if !tbw_name_ok(name) {
                bail!("{name:?} isn't a validator name or tice1 address");
            }
            if api != "-" && !tbw_api_ok(api) {
                bail!("{api:?} isn't an http(s) API address");
            }
            if keep != "-" && !tice_ok(keep) {
                bail!("{keep:?} isn't a tice1 address");
            }
            return Ok(());
        }
        Some("tbw") => {
            if args.len() != 2 || !TBW_ACTIONS.contains(&args[1].as_str()) {
                bail!("unknown root-tbw command");
            }
            return Ok(());
        }
        _ => {}
    }
    // `tool-install [COMMAND…]`: clone root-control first, then run the command, if any.
    if args.first().is_some_and(|c| c == "tool-install") {
        return if args.len() == 1 { Ok(()) } else { check_args(&args[1..]) };
    }
    let Some(cmd) = args.first() else { bail!("no command") };
    if !COMMANDS.contains(&cmd.as_str()) {
        bail!("unknown command {cmd}");
    }
    if cmd == "update" {
        match args.get(1).map(String::as_str) {
            None | Some("check") | Some("self") if args.len() <= 2 => {}
            Some("core") => {}
            _ => bail!("update takes check, self or core"),
        }
    }
    if cmd == "forger-enable" && args[1..].iter().any(|a| a != "--never-signed" && a != "--force") {
        bail!("forger-enable takes --never-signed and --force");
    }
    if args.len() > 16 {
        bail!("too many arguments");
    }
    for a in args {
        let ok = (1..=256).contains(&a.len()) && a.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:,/@=+-".contains(&b));
        if !ok {
            bail!("argument {a:?} has characters the node tool doesn't take");
        }
    }
    Ok(())
}

/// The account a command may run as: one with a node here, or (to install) any
/// regular account with a login shell.
pub fn account(user: &str) -> Result<Account> {
    candidates().into_iter().find(|a| a.name == user).with_context(|| format!("{user} isn't a regular account with a login shell"))
}

/// Get the account's systemd running (linger), so `systemctl --user` works for
/// the tool without a login.
pub async fn prepare(a: &Account, network: &str) -> Result<()> {
    if net(network).is_none() {
        bail!("unknown network {network}");
    }
    if !Path::new("/var/lib/systemd/linger").join(&a.name).exists() {
        let o = output(
            {
                let mut c = std::process::Command::new("loginctl");
                c.args(["enable-linger", &a.name]);
                c
            },
            Duration::from_secs(15),
        )
        .await?;
        if !o.status.success() {
            bail!("loginctl enable-linger {}: {}", a.name, String::from_utf8_lossy(&o.stderr).trim());
        }
    }
    let bus = PathBuf::from(format!("/run/user/{}/bus", a.uid));
    for _ in 0..40 {
        if bus.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    if !bus.exists() {
        bail!("{}'s systemd didn't start (no {})", a.name, bus.display());
    }
    Ok(())
}

// ---------- jobs ----------

pub(crate) const TITLE_MARK: &str = "@@title ";
pub(crate) const EXIT_MARK: &str = "@@exit ";

pub(crate) fn safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}
fn job_unit(user: &str, net: &str) -> String {
    format!("sm-iceroot-{}-{}", safe(user), safe(net))
}
fn job_log(st: &State, user: &str, net: &str) -> PathBuf {
    st.jobs_dir.join(format!("{}-{}.log", safe(user), safe(net)))
}

/// What each command is called on the page.
pub fn title(args: &[String]) -> String {
    let c = args.first().map(String::as_str).unwrap_or("");
    if c == "tbw-install" {
        return "Install root-tbw".into();
    }
    if c == "tbw" {
        return match args.get(1).map(String::as_str).unwrap_or("") {
            "start" => "Start root-tbw",
            "stop" => "Stop root-tbw",
            "restart" => "Restart root-tbw",
            "reload" => "Reload root-tbw's config",
            "check" => "Check root-tbw",
            "settle-now" => "Settle ended intervals now",
            "status" => "root-tbw status",
            "logs" => "root-tbw log",
            "upgrade" => "Update root-tbw",
            "apply" => "Apply root-tbw's settings",
            _ => "root-tbw",
        }
        .into();
    }
    if c == "tool-install" {
        return match args.len() {
            1 => "Install root-control".into(),
            _ => {
                let rest = title(&args[1..]);
                let mut ch = rest.chars();
                let rest = ch.next().map(|f| f.to_lowercase().chain(ch).collect::<String>()).unwrap_or_default();
                format!("Install root-control, then {rest}")
            }
        };
    }
    let role = args.get(1).map(String::as_str).filter(|r| ["relay", "forger"].contains(r));
    let what = |verb: &str| match role {
        Some(r) => format!("{verb} the {r}"),
        None => format!("{verb} the relay and forger"),
    };
    match c {
        "check" => "Check the host".into(),
        "install-relay" => "Install the relay".into(),
        "install-forger-host" => "Set up a forger-only host".into(),
        "node-id" => "Node id".into(),
        "allow-forger" => "Allow a forger".into(),
        "consensus-key" => "Create the consensus key".into(),
        "keys" => "Keys".into(),
        "configure-forger" => "Configure the forger".into(),
        "forger-enable" if args.iter().any(|a| a == "--never-signed") => "First start of the forger".into(),
        "forger-enable" => "Enable the forger service".into(),
        "status" => "Status".into(),
        "log-level" => "Log level".into(),
        "start" => what("Start"),
        "stop" => what("Stop"),
        "restart" if args.get(1).is_some_and(|a| a == "safe") => "Safe restart".into(),
        "restart" => what("Restart"),
        "update" => match args.get(1).map(String::as_str) {
            Some("self") => "Update root-control".into(),
            Some("core") if args.iter().any(|a| a == "--rollback") => "Roll back Heartwood".into(),
            Some("core") => "Update Heartwood".into(),
            _ => "Check for updates".into(),
        },
        "backup" => "Back up keys and config".into(),
        "fix-perms" => "Fix permissions".into(),
        "doctor" => "Doctor".into(),
        "doctor-ignore" => match args.get(1) {
            Some(id) => format!("Hide {id} from the doctor brief"),
            None => "Hidden doctor checks".into(),
        },
        other => other.into(),
    }
}

pub(crate) async fn unit_running(unit: &str) -> bool {
    let mut c = std::process::Command::new("/usr/bin/systemctl");
    c.args(["is-active", "--quiet", unit]);
    output(c, Duration::from_secs(5)).await.is_ok_and(|o| o.status.success())
}

/// A job's output, for a page to follow.
pub fn output_source(st: &'static State, user: &str, net: &str) -> Option<crate::joblog::Source> {
    let input = if st.mock {
        let (user, net) = (user.to_string(), net.to_string());
        crate::joblog::Input::Text(Box::new(move || crate::mock_iceroot::job_text(st, &user, &net)))
    } else {
        crate::joblog::Input::File(job_log(st, user, net), job_unit(user, net))
    };
    Some(crate::joblog::Source { input, title: TITLE_MARK, exit: EXIT_MARK })
}

/// Running or last finished jobs, from their log files.
async fn jobs(st: &State) -> Vec<IceJob> {
    let mut out = vec![];
    for e in std::fs::read_dir(&st.jobs_dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(stem) = name.strip_suffix(".log") else { continue };
        let Some((user, net)) = stem.rsplit_once('-') else { continue };
        let text = String::from_utf8_lossy(&std::fs::read(e.path()).unwrap_or_default()).to_string();
        let started = e.metadata().ok().and_then(|m| m.created().or(m.modified()).ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
        let running = unit_running(&job_unit(user, net)).await;
        out.push(parse_job(user, net, &text, running, started));
    }
    out
}

/// A job from its log: the title line, the tool's output (its "==> " lines are
/// the steps) and the exit line.
pub fn parse_job(user: &str, net: &str, text: &str, running: bool, started: i64) -> IceJob {
    let mut j = IceJob { user: user.into(), network: net.into(), running, started, ..Default::default() };
    let mut log = vec![];
    for l in crate::joblog::plain(text) {
        if let Some(t) = l.strip_prefix(TITLE_MARK) {
            let mut parts = t.split('\t');
            j.title = parts.next().unwrap_or("").to_string();
            j.args = parts.map(str::to_string).collect();
            continue;
        }
        if let Some(c) = l.strip_prefix(EXIT_MARK) {
            j.exit = c.trim().parse().ok();
            continue;
        }
        if let Some(step) = l.strip_prefix("==> ") {
            if let Some(last) = j.steps.last_mut() {
                if last.state == "running" {
                    last.state = "done".into();
                }
            }
            j.steps.push(IceStep { title: step.trim().to_string(), state: "running".into() });
        } else if l.starts_with("warning:") {
            if let Some(last) = j.steps.last_mut() {
                last.state = "warn".into();
            }
        }
        log.push(l);
    }
    let ended = j.exit.is_some() || !running;
    if ended {
        j.running = false;
        let ok = j.exit == Some(0);
        j.ok = Some(ok);
        for s in j.steps.iter_mut() {
            if s.state == "running" {
                s.state = if ok { "done" } else { "failed" }.into();
            }
        }
        if !ok && j.steps.last().is_some_and(|s| s.state != "failed") {
            if let Some(s) = j.steps.last_mut() {
                s.state = "failed".into();
            }
        }
        if j.exit.is_none() {
            log.push("The job stopped before it finished.".into());
        }
    }
    let skip = log.len().saturating_sub(crate::joblog::TAIL);
    j.log = log.split_off(skip);
    j
}

/// Start one of the tool's commands as the account, as its own systemd unit (it
/// keeps going if the agent restarts), answering yes to its questions: the page
/// asked them first. The firewall is never touched.
pub async fn start_job(st: &'static State, user: &str, network: &str, args: Vec<String>, passphrase: Option<String>, pass_kind: &str) -> Result<String> {
    check_args(&args)?;
    let n = net(network).with_context(|| format!("unknown network {network}"))?;
    let title = title(&args);
    if st.mock {
        return crate::mock_iceroot::start_job(st, user, network, args, &title);
    }
    let a = account(user)?;
    let unit = job_unit(&a.name, n.name);
    if unit_running(&unit).await {
        bail!("another job is still running for {} on {}", a.name, n.name);
    }
    let installed = tool_path(&a).is_file();
    let mut args = args;
    if args[0] == "tbw-install" {
        if tbw_install(&a).is_some() {
            bail!("root-tbw is already installed for {}", a.name);
        }
    } else if args[0] == "tbw" {
        if tbw_install(&a).is_none() {
            bail!("root-tbw isn't installed for {}", a.name);
        }
        st.tbw_upd.lock().unwrap().remove(&a.name);
    } else if args[0] == "tool-install" {
        if installed {
            if args.len() == 1 {
                bail!("root-control is already installed for {} (~/{TOOL_DIR})", a.name);
            }
            args.remove(0);
        } else if a.home.join(TOOL_DIR).exists() {
            bail!("~/{TOOL_DIR} exists for {} but has no root-control script in it; move it aside first", a.name);
        }
    } else if !installed {
        bail!("root-control isn't installed for {}: install it first", a.name);
    }
    prepare(&a, n.name).await?;
    if let Some(p) = passphrase.filter(|p| !p.is_empty()) {
        write_passphrase(&a, n.name, pass_kind, &p)?;
    }
    std::fs::create_dir_all(&st.jobs_dir)?;
    std::fs::set_permissions(&st.jobs_dir, std::fs::Permissions::from_mode(0o700))?;
    let log = job_log(st, &a.name, n.name);
    let _ = std::fs::remove_file(&log);
    let head = std::iter::once(title.clone()).chain(args.iter().cloned()).collect::<Vec<_>>().join("\t");
    let mut cmd: Vec<String> = vec![
        format!("--unit={unit}"),
        "--collect".into(),
        "--quiet".into(),
        format!("--description=Server Manager: {} for {}", if args[0].starts_with("tbw") { args.join(" ") } else { format!("root-control {}", args.join(" ")) }, a.name),
        "--property=Type=exec".into(),
        format!("--uid={}", a.uid),
        format!("--gid={}", a.gid),
        format!("--working-directory={}", a.home.display()),
        format!("--property=StandardOutput=truncate:{}", log.display()),
        "--property=StandardError=inherit".into(),
    ];
    for e in user_env(&a, n.name).into_iter().chain(["ROOT_CONTROL_FIREWALL=skip".into()]) {
        cmd.push(format!("--setenv={e}"));
    }
    cmd.push("--".into());
    cmd.extend(crate::joblog::wrap(&format!("{TITLE_MARK}{head}"), EXIT_MARK));
    cmd.extend(["/bin/bash".into(), "-c".into(), job_script(n.name), "iceroot-job".into()]);
    cmd.extend(args.iter().cloned());
    let mut c = std::process::Command::new("/usr/bin/systemd-run");
    c.args(&cmd);
    let o = output(c, Duration::from_secs(20)).await?;
    if !o.status.success() {
        bail!("couldn't start the job: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    invalidate(st, &a.name, n.name);
    Ok(format!("{title}…"))
}

/// A step line in a job's script, coloured as root-control prints its own.
pub(crate) const STEP_FN: &str = r#"step() { printf '\033[38;2;115;191;255m==>\033[0m %s\n' "$*"; }"#;

/// The job's shell: (for `tool-install`) the clone and the alias a first run from a
/// terminal would add, then the command.
fn job_script(net: &str) -> String {
    format!(
        r#"{STEP_FN}
rc="$HOME/{TOOL_DIR}/root-control"
tbw() {{
  t=""
  for p in /usr/local/bin/root-tbw "$HOME/.local/bin/root-tbw"; do [ -x "$p" ] && {{ t=$p; break; }}; done
  [ -n "$t" ] || {{ echo "root-tbw isn't installed"; return 1; }}
  case "$1" in
    apply) "$t" check || return; echo; "$t" reload || step "The service isn't running: the settings apply when it starts" ;;
    logs) "$t" logs -n 200 ;;
    *) "$t" "$1" ;;
  esac
}}
job() {{
  if [ "$1" = tbw ]; then tbw "$2"; return; fi
  if [ "$1" = tbw-install ]; then
    step "Installing root-tbw from {TBW_INSTALL}"
    echo "    rootless (a user service, ~/.local/bin), in shadow mode: nothing is sent until payouts are enabled"
    f=$(mktemp) || return
    curl --proto =https --tlsv1.2 -fsSL -o "$f" {TBW_INSTALL} || {{ rm -f "$f"; return 1; }}
    api=$3; [ "$api" = - ] && api=""
    keep=$4; [ "$keep" = - ] && keep=""
    TBW_VALIDATOR="$2" TBW_API="$api" TBW_KEEP="$keep" /bin/bash "$f" --rootless -y; r=$?
    rm -f "$f"
    return $r
  fi
  if [ "$1" = tool-install ]; then
    shift
    step "Cloning {TOOL_URL} into ~/{TOOL_DIR}"
    git clone {TOOL_URL} "$HOME/{TOOL_DIR}" || return
    step "Adding the rcontrol alias and tab completion to ~/.bashrc"
    /bin/bash "$rc" alias || return
    [ $# -gt 0 ] || {{ /bin/bash "$rc" version; return; }}
  fi
  /bin/bash "$rc" --network {net} --yes "$@"
}}
job "$@""#
    )
}

/// A passphrase the user typed, at the path the tool uses for that key (it then
/// takes the file as it is). Never overwrites one.
fn write_passphrase(a: &Account, net: &str, kind: &str, pass: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if !["node", "consensus"].contains(&kind) {
        bail!("unknown passphrase kind");
    }
    if pass.chars().count() < 12 || pass.contains(['\n', '\r']) {
        bail!("the passphrase needs 12 characters or more, on one line");
    }
    let docs = a.home.join(format!("heartwood-{kind}.pass"));
    let mine = a.home.join(format!("heartwood-{net}-{kind}.pass"));
    if mine.exists() || (net == "testnet" && docs.exists()) {
        bail!("a {kind} passphrase file already exists; the tool uses that one");
    }
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&mine).with_context(|| format!("writing {}", mine.display()))?;
    f.write_all(format!("{pass}\n").as_bytes())?;
    std::os::unix::fs::chown(&mine, Some(a.uid), Some(a.gid))?;
    Ok(())
}

pub async fn cancel_job(st: &State, user: &str, network: &str) -> Result<String> {
    if st.mock {
        st.mock_jobs.lock().unwrap().remove(&format!("{user}/{network}"));
        return Ok("Stopped".into());
    }
    let unit = job_unit(user, network);
    if !unit_running(&unit).await {
        bail!("no job is running");
    }
    let mut c = std::process::Command::new("/usr/bin/systemctl");
    c.args(["stop", &unit]);
    let o = output(c, Duration::from_secs(60)).await?;
    if !o.status.success() {
        bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok("Stopped the job".into())
}

pub async fn dismiss_job(st: &State, user: &str, network: &str) -> Result<String> {
    if st.mock {
        st.mock_jobs.lock().unwrap().remove(&format!("{user}/{network}"));
        return Ok("Dismissed".into());
    }
    if unit_running(&job_unit(user, network)).await {
        bail!("the job is still running");
    }
    let _ = std::fs::remove_file(job_log(st, user, network));
    Ok("Dismissed".into())
}

// ---------- service logs ----------

/// The node's units' journal lines, read as root from the system journal (the
/// account's own journal is part of it).
pub async fn logs(st: &State, user: &str, network: &str, roles: &[String], cursor: &str, lines: u32) -> Result<(Vec<IceLogLine>, String)> {
    let n = net(network).with_context(|| format!("unknown network {network}"))?;
    let roles: Vec<&str> = if roles.is_empty() { ROLES.to_vec() } else { ROLES.iter().copied().filter(|r| roles.iter().any(|x| x == r)).collect() };
    if st.mock {
        return Ok(crate::mock_iceroot::logs(&roles, cursor, lines));
    }
    let a = account(user)?;
    let mut c = std::process::Command::new("/usr/bin/journalctl");
    c.args(["--no-pager", "-o", "json", "-n", &lines.clamp(1, 2000).to_string()]);
    if !cursor.is_empty() {
        if !cursor.bytes().all(|b| b.is_ascii_alphanumeric() || b"=;_-".contains(&b)) || cursor.len() > 512 {
            bail!("bad cursor");
        }
        c.arg(format!("--after-cursor={cursor}"));
    }
    c.arg(format!("_UID={}", a.uid));
    for r in &roles {
        c.arg(format!("_SYSTEMD_USER_UNIT={}", unit_name(n.name, r)));
    }
    let o = output(c, Duration::from_secs(15)).await?;
    let mut out = vec![];
    let mut last = cursor.to_string();
    for l in String::from_utf8_lossy(&o.stdout).lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        if let Some(c) = v["__CURSOR"].as_str() {
            last = c.to_string();
        }
        let msg = match &v["MESSAGE"] {
            Value::String(s) => s.clone(),
            Value::Array(b) => String::from_utf8_lossy(&b.iter().filter_map(|x| x.as_u64().map(|x| x as u8)).collect::<Vec<_>>()).to_string(),
            _ => continue,
        };
        let unit = v["_SYSTEMD_USER_UNIT"].as_str().unwrap_or("");
        let role = ROLES.iter().find(|r| unit_name(n.name, r) == unit).copied().unwrap_or("");
        let t = v["__REALTIME_TIMESTAMP"].as_str().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0) / 1000;
        out.push(IceLogLine { t, role: role.into(), msg: strip_ansi(&msg) });
    }
    Ok((out, last))
}

pub async fn install_tools(sw: &'static software::State) -> Result<String> {
    let missing = missing_tools();
    if missing.is_empty() {
        bail!("everything the node tool needs is installed");
    }
    let pkgs: Vec<&str> = NEEDS.iter().filter(|(c, _)| missing.iter().any(|m| m == c)).map(|(_, p)| *p).collect();
    let mut args = vec!["install"];
    args.extend(pkgs);
    software::start(sw, "Install node tools", vec![software::apt_get(&args)]).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_leaves_out_the_disk_cache() {
        let stat = "anon 587874304\nfile 781283328\nkernel 9023488\nshmem 0\nfile_mapped 15667200\nslab_reclaimable 7129872\nslab 7560088\n";
        assert_eq!(mem_used("1379954688\n", stat), 591541488);
        assert_eq!(mem_used("1000", "file 600\nshmem 100\n"), 500);
        assert_eq!(mem_used("1000", ""), 1000);
        assert_eq!(mem_used("", ""), 0);
    }

    #[test]
    fn args_are_checked() {
        let a = |v: &[&str]| check_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(a(&["status"]).is_ok());
        assert!(a(&["configure-forger", "--address", "tice1qqnxgevx357qskgfqe9w93wpagn5y7um0ftw2u3tzxmxmhvlwl2qccnmc5", "--relay", "192.0.2.4,17668,ab12"]).is_ok());
        assert!(a(&["update", "core", "--tag", "v0.1.0-testnet.4", "--backup-db"]).is_ok());
        assert!(a(&["update", "core", "--rollback"]).is_ok());
        assert!(a(&["update"]).is_ok());
        assert!(a(&["update", "self"]).is_ok());
        assert!(a(&["update", "self", "--force"]).is_err());
        assert!(a(&["update", "everything"]).is_err());
        assert!(a(&["upgrade"]).is_err());
        assert!(a(&["forger-enable", "--never-signed"]).is_ok());
        assert!(a(&["forger-enable", "--force"]).is_ok());
        assert!(a(&["forger-enable", "--address"]).is_err());
        assert!(a(&["forger-first-start"]).is_err());
        assert_eq!(title(&["forger-enable".into(), "--never-signed".into()]), "First start of the forger");
        assert_eq!(title(&["forger-enable".into()]), "Enable the forger service");
        assert!(a(&["tool-install"]).is_ok());
        assert!(a(&["tool-install", "install-relay"]).is_ok());
        assert!(a(&["tool-install", "rm"]).is_err());
        assert!(a(&[]).is_err());
        assert!(a(&["rm"]).is_err());
        assert!(a(&["status", "$(id)"]).is_err());
        assert!(a(&["logs", "relay;id"]).is_err());
        assert!(a(&["status", ""]).is_err());
    }

    #[test]
    fn update_report_parses() {
        // As root-control 0.1.0 prints it, padded columns and all.
        let u = parse_updates(
            "==> Versions (testnet)\n    root-control  installed 0.1.0 (0f96bed)        available 0.1.0 (1a2b3c4)        update available: root-control update self\n    heartwood     installed v0.1.0-testnet.3       available v0.1.0-testnet.3       current\n",
        );
        assert_eq!((u.tool.installed.as_str(), u.tool.available.as_str(), u.tool.state.as_str()), ("0.1.0 (0f96bed)", "0.1.0 (1a2b3c4)", "update"));
        assert_eq!((u.heartwood.installed.as_str(), u.heartwood.state.as_str()), ("v0.1.0-testnet.3", "current"));
        let u = parse_updates("    root-control  installed 0.1.0                  available -                      not a git clone: no self update\n    heartwood     installed -                      available v0.1.0-testnet.3       not installed: root-control install-relay\n");
        assert_eq!((u.tool.available.as_str(), u.tool.state.as_str(), u.tool.note.as_str()), ("", "other", "not a git clone: no self update"));
        assert_eq!((u.heartwood.installed.as_str(), u.heartwood.available.as_str(), u.heartwood.state.as_str()), ("", "v0.1.0-testnet.3", "other"));
        // A version long enough to fill its column: one space before the state.
        // root-control after Heartwood v0.1.0-testnet.3: `heartwood update --check`.
        let u = parse_updates("    heartwood     installed v0.1.0-testnet.3        available v0.1.0-testnet.4        update available: root-control update core\n  - lowest supported Heartwood release: v0.1.0-testnet.3 (from the signed channel)\n");
        assert_eq!((u.heartwood.installed.as_str(), u.heartwood.available.as_str(), u.heartwood.state.as_str()), ("v0.1.0-testnet.3", "v0.1.0-testnet.4", "update"));
        let u = parse_updates("    heartwood     installed heartwood 0.1.0       available v0.1.0-testnet.3        not supported\n");
        assert_eq!((u.heartwood.installed.as_str(), u.heartwood.available.as_str(), u.heartwood.state.as_str()), ("heartwood 0.1.0", "v0.1.0-testnet.3", "unsupported"));
        let u = parse_updates("    heartwood     installed v0.1.0-testnet.3        available -                      could not check (heartwood update --check failed)\n");
        assert_eq!((u.heartwood.available.as_str(), u.heartwood.state.as_str(), u.heartwood.note.as_str()), ("", "other", "could not check (heartwood update --check failed)"));
        let u = parse_updates("    heartwood     installed v0.1.0-testnet.3-very-long available v0.1.0-testnet.4-very-long update available: root-control update core\n");
        assert_eq!((u.heartwood.available.as_str(), u.heartwood.state.as_str()), ("v0.1.0-testnet.4-very-long", "update"));
    }

    #[test]
    fn job_script_runs_the_accounts_copy() {
        let s = job_script("testnet");
        assert!(s.contains(r#"rc="$HOME/root-control/root-control""#));
        assert!(s.contains("git clone https://github.com/geopsllc/root-control \"$HOME/root-control\""));
        assert!(s.contains(r#"/bin/bash "$rc" --network testnet --yes "$@""#));
        assert!(!s.contains("/run/"));
    }

    #[test]
    fn chain_and_validator_parse() {
        let n = &NETS[0];
        let v = json!({"current_block_identifier":{"index":12,"hash":"x"},"current_block_timestamp":1797012000000i64,"genesis_block_identifier":{"index":1,"hash":n.genesis},"sync_status":{"current_index":12,"target_index":15,"stage":"idle","synced":true},"metadata":{"chain_id":17668,"protocol_version":2,"software_version":"4.3.1-heartwood.0.1.0","round":1,"seats":53,"finalized_height":10}});
        let c = parse_chain(&v, n);
        assert!(c.genesis_ok && c.synced && c.unknown_activation.is_none());
        let mut held = v.clone();
        held["sync_status"] = json!({"current_index":12,"stage":"upgrade_required","synced":false});
        held["metadata"]["unknown_activation"] = json!({"height":13,"protocol_version":4,"seats":36,"of":53,"quorum":36,"upgrade_required":true});
        let h = parse_chain(&held, n);
        let u = h.unknown_activation.unwrap();
        assert!(!h.synced && u.upgrade_required);
        assert_eq!((h.stage.as_str(), u.height, u.protocol_version, u.seats, u.of, u.quorum), ("upgrade_required", 13, 4, 36, 53, 36));
        assert_eq!((c.height, c.target, c.finalized, c.seats, c.block_time), (12, 15, 10, 53, 1797012000));
        let mut bad = v.clone();
        bad["genesis_block_identifier"]["hash"] = json!("ff");
        assert!(!parse_chain(&bad, n).genesis_ok);
        let val = json!({"name":"g","status":"active","registration_height":1,"keys":{"consensus":{"key_id":"a7"}},"ranking":{"rank":3,"seated":true,"vote_weight":"5","voters":2}});
        let fin = json!({"seated":true,"eligible":true,"jailed":null});
        let p = parse_validator(&val, &fin);
        assert_eq!((p.rank, p.voters, p.seated, p.eligible, p.jailed.clone()), (3, 2, true, Some(true), None));
        assert_eq!(p.consensus_key, "a7");
    }

    #[test]
    fn tcp_peers() {
        // 17668 = 0x4504: one listener, one inbound, one outbound, one loopback.
        let t = "  sl  local_address rem_address   st\n   0: 00000000:4504 00000000:0000 0A 0\n   1: 0A00000A:4504 0B00000A:D431 01 0\n   2: 0A00000A:9C40 0C00000A:4504 01 0\n   3: 0100007F:4504 0100007F:A000 01 0\n";
        let v = parse_tcp(t);
        assert_eq!(v.len(), 3);
        assert_eq!(v.iter().filter(|(l, r)| l.1 == 17668 && !loopback(&r.0)).count(), 1);
        assert_eq!(v.iter().filter(|(_, r)| r.1 == 17668).count(), 1);
        assert!(loopback("0100007F"));
        assert!(!loopback("0B00000A"));
        assert!(loopback("00000000000000000000000001000000"));
    }

    #[test]
    fn doctor_brief_hides() {
        let j = br#"{"format":"heartwood-doctor-report/2","findings":[
            {"id":"process.roles","status":"pass","advice":"The relay runs."},
            {"id":"peers.count","status":"unknown","advice":"could not read the socket table"},
            {"id":"slots.active","status":"skipped","advice":"not this host"},
            {"id":"host.resources","status":"warn","advice":"2 CPUs"},
            {"id":"clock.sync","status":"warn","advice":"300 ms off"}]}"#;
        let d = doctor_brief(j, "").unwrap();
        assert_eq!((d.code, d.summary.as_str()), (1, "1 pass, 2 warn, 0 fail"));
        assert_eq!(d.lines, ["WARN  host.resources  2 CPUs", "WARN  clock.sync  300 ms off"]);
        let d = doctor_brief(j, "host.resources,clock.sync").unwrap();
        assert_eq!((d.code, d.summary.as_str(), d.lines.len()), (0, "1 pass, 0 warn, 0 fail; hidden: host.resources, clock.sync", 0));
        assert!(doctor_brief(b"Summary: 1 ok", "").is_none());
    }

    #[test]
    fn doctor_parse() {
        let d = parse_doctor("\x1b[33mWARN\x1b[0m keys.stray: validators.json unused\nOK  api\nSummary: 12 ok, 1 warn, 0 fail\n", 1);
        assert_eq!(d.summary, "12 ok, 1 warn, 0 fail");
        assert_eq!(d.lines, ["WARN keys.stray: validators.json unused"]);
    }

    #[test]
    fn job_log_parse() {
        let log = "@@title Install the relay\tinstall-relay\n==> Release\n    ok verified\n==> Join bundle\nwarning: slow mirror\n==> Seeds\n";
        let j = parse_job("ice", "testnet", log, true, 5);
        assert_eq!(j.title, "Install the relay");
        assert_eq!(j.args, ["install-relay"]);
        assert!(j.running && j.ok.is_none());
        let st: Vec<&str> = j.steps.iter().map(|s| s.state.as_str()).collect();
        assert_eq!(st, ["done", "warn", "running"]);
        let done = parse_job("ice", "testnet", &format!("{log}    ok seeds\n@@exit 0\n"), false, 5);
        assert_eq!(done.ok, Some(true));
        assert_eq!(done.steps.last().unwrap().state, "done");
        let failed = parse_job("ice", "testnet", &format!("{log}error: no network\n@@exit 1\n"), false, 5);
        assert_eq!((failed.ok, failed.exit), (Some(false), Some(1)));
        assert_eq!(failed.steps.last().unwrap().state, "failed");
        let killed = parse_job("ice", "testnet", log, false, 5);
        assert_eq!(killed.ok, Some(false));
        assert!(killed.log.last().unwrap().contains("stopped before"));
    }

    #[test]
    fn firewall_port() {
        let st = "Status: active\n\nTo                         Action      From\n--                         ------      ----\n22/tcp                     ALLOW       Anywhere\n17668/tcp                  ALLOW       Anywhere\n";
        assert_eq!(port_state(st, 17668), "open");
        assert_eq!(port_state(st, 17669), "closed");
        assert_eq!(port_state("Status: inactive\n", 17668), "inactive");
        assert_eq!(port_state("", 17668), "none");
    }

    #[test]
    fn tbw_parse() {
        let j = r#"{"version":"0.1.1","validator":{"name":"v","address":"tice1x","network":"testnet","chain_id":17668},"live":false,"running":true,
            "indexed":{"height":10,"at":5000},"terms":{"share_bp":500,"days":1,"payout":"tice1x","interval_start":1,"interval_end":2,"window_end":3},
            "pending_terms":null,"last_check":{"at":4000,"changes":0},"settling":1,"short_or_late":0,"in_flight":0,
            "blocks":{"count":3,"scanned_height":10,"in_interval":1,"interval_payout":"5","recent":[{"height":9,"at":1,"round":2,"reward":"1","fee":"0","payout":"1"}]},
            "intervals":[{"start":1,"end":2,"share_bp":500,"days":1,"status":"shadow","pool":"0","owed":"0","expected":"0","credited":"0","voters":0,"rounds":0,"note":null}],
            "paid":{"count":0,"total":"0","fees":"0","failed":0,"pending":0},"payouts":[],"something_new":1}"#;
        let s: IceTbwStatus = serde_json::from_str(j).unwrap();
        assert_eq!((s.validator.name.as_str(), s.blocks.count, s.blocks.recent[0].height, s.terms.unwrap().share_bp, s.intervals[0].status.as_str()), ("v", 3, 9, 500, "shadow"));
        assert!(tbw_error("error: unexpected argument '--json' found\n\nUsage: root-tbw status\n").contains("0.1.1"));
        assert_eq!(tbw_error("Error: database has no validator_name: run  root-tbw init\n"), "database has no validator_name: run  root-tbw init");
    }

    #[test]
    fn tbw_config_edits() {
        let t = "# root-tbw\n[network]\napi = \"https://api-testnet.iceroot.com/api\"\n\n[payout]\n# false = shadow\nenabled = false\nmemo = \"a \\\"b\\\" - sharing\"\nmax_fee = 1 # ROOT\n# keep_address = \"tice1...\"\n";
        assert_eq!(toml_get(t, "network", "api").as_deref(), Some("https://api-testnet.iceroot.com/api"));
        assert_eq!(toml_get(t, "payout", "memo").as_deref(), Some("a \"b\" - sharing"));
        assert_eq!(toml_get(t, "payout", "max_fee").as_deref(), Some("1"));
        assert_eq!(toml_get(t, "payout", "keep_address"), None);
        assert_eq!(toml_get(t, "network", "enabled"), None);
        let u = toml_set(t, "payout", "enabled", Some("true"));
        assert!(u.contains("# false = shadow\nenabled = true\n"));
        let u = toml_set(&u, "payout", "keep_address", Some(&toml_str("tice1x")));
        assert!(u.contains("\nkeep_address = \"tice1x\"\n") && !u.contains("# keep_address"));
        let u = toml_set(&u, "payout", "keep_address", None);
        assert!(u.contains("# keep_address = \"tice1x\""));
        assert_eq!(toml_get(&u, "payout", "keep_address"), None);
        assert_eq!(toml_get(&u, "payout", "sweep"), None);
        let u = toml_set(&u, "payout", "sweep", Some("false"));
        assert_eq!(toml_get(&u, "payout", "sweep").as_deref(), Some("false"));
        let u = toml_set(&u, "payout", "delay_minutes", Some("10"));
        assert!(u.contains("[payout]\ndelay_minutes = 10\n"));
        let u = toml_set(&u, "validator", "name", Some(&toml_str("frost")));
        assert!(u.ends_with("\n[validator]\nname = \"frost\"\n"));
        assert_eq!(toml_get(&u, "payout", "memo"), toml_get(t, "payout", "memo"));
        assert_eq!(toml_str(r#"x"y\z"#), r#""x\"y\\z""#);
    }

    #[test]
    fn tbw_args_and_phrase() {
        let v = |a: &[&str]| check_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let addr = "tice1qqnxgevx357qskgfqe9w93wpagn5y7um0ftw2u3tzxmxmhvlwl2qccnmc5";
        assert!(v(&["tbw-install", "frostbyte", "-", "-"]).is_ok());
        assert!(v(&["tbw-install", "frostbyte", "http://127.0.0.1:17669/api", addr]).is_ok());
        assert!(v(&["tbw-install", "frost byte", "-", "-"]).is_err());
        assert!(v(&["tbw-install", "frostbyte", "ftp://x", "-"]).is_err());
        assert!(v(&["tbw-install", "frostbyte", "-", "tice1abc"]).is_err());
        assert!(v(&["tbw-install", "frostbyte"]).is_err());
        assert!(v(&["tbw", "upgrade"]).is_ok() && v(&["tbw", "apply"]).is_ok());
        assert!(v(&["tbw", "init"]).is_err() && v(&["tbw", "logs", "-f"]).is_err());
        let p = "Abandon  ".to_string() + &["abandon"; 22].join(" ") + " art";
        assert_eq!(normalize_phrase(&p).unwrap().split(' ').count(), 24);
        assert!(normalize_phrase("one two three").is_err());
        assert!(normalize_phrase(&(["abandon"; 11].join(" ") + " 4rt")).is_err());
        let ok = IceTbwSettings { api: "http://127.0.0.1:17669/api".into(), name: "frostbyte".into(), memo: "m".into(), delay_minutes: 5, min_amount: "0".into(), max_fee: "0.5".into(), ..Default::default() };
        assert!(check_settings(&ok).is_ok());
        assert!(check_settings(&IceTbwSettings { max_fee: "0.000".into(), ..ok.clone() }).is_err());
        assert!(check_settings(&IceTbwSettings { min_amount: "1e3".into(), ..ok.clone() }).is_err());
        assert!(check_settings(&IceTbwSettings { delay_minutes: 721, ..ok.clone() }).is_err());
        assert!(check_settings(&IceTbwSettings { memo: "a\nb".into(), ..ok.clone() }).is_err());
        let u = parse_tbw_check("installed  0.1.1\nlatest     0.1.2 (v0.1.2)\nan upgrade is available: root-tbw upgrade\n");
        assert_eq!((u.version.as_str(), u.latest.as_str(), u.update), ("0.1.1", "0.1.2", true));
        assert!(!parse_tbw_check("installed  0.1.2\nlatest     0.1.2 (v0.1.2)\nup to date\n").update);
        assert_eq!(title(&["tbw".into(), "upgrade".into()]), "Update root-tbw");
    }

    #[test]
    fn titles() {
        let t = |v: &[&str]| title(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(t(&["restart", "relay"]), "Restart the relay");
        assert_eq!(t(&["restart", "safe"]), "Safe restart");
        assert_eq!(t(&["stop", "all"]), "Stop the relay and forger");
        assert_eq!(t(&["install-relay"]), "Install the relay");
    }

    #[test]
    fn state_values() {
        assert_eq!(state_get("ROLE=relay\nVALIDATOR_ADDRESS=tice1x\nROLE=forger\n", "ROLE"), "forger");
        assert_eq!(state_get("", "ROLE"), "");
    }
}

// ---------- root-tbw (reward sharing) ----------

const TBW_EVERY: Duration = Duration::from_secs(30);
const TBW_UNIT: &str = "root-tbw.service";
/// root-tbw's installer (it also upgrades), on its main branch (IceRoot testnet).
const TBW_INSTALL: &str = "https://raw.githubusercontent.com/geopsllc/root-tbw/main/install.sh";
/// `tbw ACTION` jobs: root-tbw's own commands, plus `apply` (check, then reload).
const TBW_ACTIONS: &[&str] = &["start", "stop", "restart", "reload", "check", "settle-now", "status", "logs", "upgrade", "apply"];
/// How often `root-tbw upgrade --check` asks GitHub.
const TBW_UPD_EVERY: Duration = Duration::from_secs(1800);

#[derive(Clone, Default)]
pub(crate) struct TbwUpd {
    pub version: String,
    pub latest: String,
    pub update: bool,
    pub at: i64,
    pub error: String,
}

fn tice_ok(a: &str) -> bool {
    a.len() == 63 && a.starts_with("tice1") && a[5..].bytes().all(|b| b"qpzry9x8gf2tvdw0s3jn54khce6mua7l".contains(&b))
}
fn tbw_name_ok(n: &str) -> bool {
    tice_ok(n) || ((1..=64).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
}
fn tbw_api_ok(u: &str) -> bool {
    (u.starts_with("http://") || u.starts_with("https://")) && u.len() <= 200 && u.bytes().all(|b| b.is_ascii_alphanumeric() || b".:/-_[]%".contains(&b))
}
pub(crate) fn amount_ok(v: &str) -> bool {
    let (i, f) = v.split_once('.').unwrap_or((v, "0"));
    (1..=12).contains(&i.len()) && (1..=18).contains(&f.len()) && i.bytes().chain(f.bytes()).all(|b| b.is_ascii_digit())
}

/// Where root-tbw lives for an account: its config and binary.
fn tbw_install(a: &Account) -> Option<(PathBuf, PathBuf)> {
    let cfg = a.home.join(".root-tbw/config.toml");
    if !cfg.is_file() {
        return None;
    }
    let bin = [PathBuf::from("/usr/local/bin/root-tbw"), a.home.join(".local/bin/root-tbw")].into_iter().find(|p| p.is_file())?;
    Some((cfg, bin))
}

/// "system" when /etc/systemd/system/root-tbw.service runs as this account, "user" for a
/// rootless install's user unit, "" for none.
fn tbw_service_kind(a: &Account) -> &'static str {
    let sys = std::fs::read_to_string(format!("/etc/systemd/system/{TBW_UNIT}")).unwrap_or_default();
    if sys.lines().any(|l| l.trim() == format!("User={}", a.name)) {
        return "system";
    }
    if a.home.join(".config/systemd/user").join(TBW_UNIT).is_file() {
        return "user";
    }
    ""
}

async fn tbw_all(st: &'static State) -> Vec<IceTbw> {
    let mut out = vec![];
    for a in candidates() {
        let Some((cfg, bin)) = tbw_install(&a) else { continue };
        let mut t = IceTbw { user: a.name.clone(), service: tbw_service_kind(&a).into(), config: tbw_settings(&cfg), ..Default::default() };
        let u = tbw_update(st, &a, &bin).await;
        (t.version, t.latest, t.update, t.update_at, t.update_error) = (u.version, u.latest, u.update, u.at, u.error);
        if !t.service.is_empty() {
            let mut c = std::process::Command::new("systemctl");
            if t.service == "user" {
                c.args(["--user", "-M", &format!("{}@", a.name)]);
            }
            c.args(["show", "-p", "ActiveState,StateChangeTimestampMonotonic,NRestarts", TBW_UNIT]);
            if let Ok(o) = output(c, Duration::from_secs(5)).await {
                let text = String::from_utf8_lossy(&o.stdout).to_string();
                let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix('='))).unwrap_or("").to_string();
                t.active = get("ActiveState");
                t.restarts = get("NRestarts").parse().unwrap_or(0);
                let (mono, up): (u64, u64) = (get("StateChangeTimestampMonotonic").parse().unwrap_or(0), uptime_us());
                t.since = if mono > 0 && up > mono { now() - ((up - mono) / 1_000_000) as i64 } else { 0 };
            }
        }
        let cached = st.tbw.lock().unwrap().get(&a.name).cloned();
        if let Some((_, at, status, err)) = &cached {
            (t.read_at, t.status, t.error) = (*at, status.clone(), err.clone());
        }
        t.updating = cached.as_ref().is_none_or(|c| c.0.elapsed() > TBW_EVERY + TBW_GRACE);
        if cached.as_ref().is_none_or(|c| c.0.elapsed() > TBW_EVERY) {
            let a2 = a.clone();
            spawn_once(st, format!("{}/tbw", a.name), async move {
                let (status, err) = tbw_status(&a2, &cfg, &bin).await;
                st.tbw.lock().unwrap().insert(a2.name.clone(), (Instant::now(), now(), status, err));
            });
        }
        out.push(t);
    }
    out
}

/// `root-tbw status --json`, as the account.
async fn tbw_status(a: &Account, cfg: &Path, bin: &Path) -> (Option<IceTbwStatus>, String) {
    let cfg = cfg.display().to_string();
    let c = as_user(a, "", &bin.display().to_string(), &["--config", &cfg, "status", "--json"]);
    match output(c, Duration::from_secs(20)).await {
        Ok(o) if o.status.success() => match serde_json::from_slice::<IceTbwStatus>(&o.stdout) {
            Ok(s) => (Some(s), String::new()),
            Err(e) => (None, format!("couldn't read root-tbw's status: {e}")),
        },
        Ok(o) => (None, tbw_error(&String::from_utf8_lossy(&o.stderr))),
        Err(e) => (None, format!("couldn't run root-tbw: {e:#}")),
    }
}

/// A failed `status --json`, in a line for the page.
pub(crate) fn tbw_error(stderr: &str) -> String {
    if stderr.contains("--json") && (stderr.contains("unexpected argument") || stderr.contains("unrecognized")) {
        return "This root-tbw is older than 0.1.1, which this page needs. Upgrade it with  root-tbw upgrade".into();
    }
    let line = strip_ansi(stderr).lines().map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with("Usage") && !l.starts_with("For more")).unwrap_or("").to_string();
    if line.is_empty() { "root-tbw status failed".into() } else { line.trim_start_matches("Error: ").trim_start_matches("error: ").to_string() }
}

// ---------- root-tbw: settings, recovery phrase, update check ----------

/// A key's value in `[section]` of a TOML file, as written (quotes removed from strings).
pub(crate) fn toml_get(text: &str, section: &str, key: &str) -> Option<String> {
    let mut cur = String::new();
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') && t.ends_with(']') {
            cur = t[1..t.len() - 1].trim().to_string();
            continue;
        }
        if cur != section {
            continue;
        }
        let Some((k, v)) = t.split_once('=') else { continue };
        if k.trim() != key {
            continue;
        }
        let v = v.trim();
        if let Some(rest) = v.strip_prefix('"') {
            let mut out = String::new();
            let mut it = rest.chars();
            while let Some(c) = it.next() {
                match c {
                    '"' => break,
                    '\\' => match it.next() {
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some(o) => out.push(o),
                        None => {}
                    },
                    o => out.push(o),
                }
            }
            return Some(out);
        }
        return Some(v.split('#').next().unwrap_or("").trim().to_string());
    }
    None
}

/// Set (or with None, comment out) `key` in `[section]`, keeping every other line. A
/// commented-out `# key = …` in the section is replaced in place; a missing key goes
/// right after the section header; a missing section goes at the end.
pub(crate) fn toml_set(text: &str, section: &str, key: &str, value: Option<&str>) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut cur = String::new();
    let (mut header, mut active, mut commented) = (None, None, None);
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        if t.starts_with('[') && t.ends_with(']') {
            cur = t[1..t.len() - 1].trim().to_string();
            if cur == section && header.is_none() {
                header = Some(i);
            }
            continue;
        }
        if cur != section {
            continue;
        }
        let is_key = |s: &str| s.split_once('=').is_some_and(|(k, _)| k.trim() == key);
        if active.is_none() && is_key(t) {
            active = Some(i);
        } else if commented.is_none() && t.strip_prefix('#').is_some_and(|r| is_key(r.trim_start())) {
            commented = Some(i);
        }
    }
    let line = value.map(|v| format!("{key} = {v}"));
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    match (active, line) {
        (Some(i), Some(l)) => out[i] = l,
        (Some(i), None) => out[i] = format!("# {}", lines[i].trim()),
        (None, None) => {}
        (None, Some(l)) => match (commented, header) {
            (Some(i), _) => out[i] = l,
            (None, Some(h)) => out.insert(h + 1, l),
            (None, None) => {
                out.push(String::new());
                out.push(format!("[{section}]"));
                out.push(l);
            }
        },
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

pub(crate) fn toml_str(v: &str) -> String {
    let mut s = String::from("\"");
    for c in v.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

/// A file in the account's home, read as root only when it's a plain file (no link).
pub(crate) fn read_plain(p: &Path) -> Option<String> {
    let m = std::fs::symlink_metadata(p).ok()?;
    if !m.file_type().is_file() {
        return None;
    }
    std::fs::read_to_string(p).ok()
}

/// The secret file root-tbw reads: `secret_file` relative to the config's folder, which
/// must stay inside it.
fn tbw_secret_path(cfg: &Path, text: &str) -> Result<PathBuf> {
    let name = toml_get(text, "payout", "secret_file").unwrap_or_else(|| "secret.toml".into());
    if name.is_empty() || name.starts_with('/') || name.split('/').any(|c| c == ".." || c.is_empty()) {
        bail!("payout.secret_file isn't a file in ~/.root-tbw; set the phrase on the server");
    }
    Ok(cfg.parent().unwrap_or(Path::new(".")).join(name))
}

fn tbw_settings(cfg: &Path) -> Option<IceTbwSettings> {
    let text = read_plain(cfg)?;
    let g = |s: &str, k: &str| toml_get(&text, s, k).unwrap_or_default();
    let phrase = tbw_secret_path(cfg, &text).ok().and_then(|p| read_plain(&p)).is_some_and(|t| toml_get(&format!("[s]\n{t}"), "s", "phrase").is_some_and(|p| !p.trim().is_empty()));
    Some(IceTbwSettings {
        api: g("network", "api"),
        name: g("validator", "name"),
        enabled: toml_get(&text, "payout", "enabled").is_none_or(|v| v == "true"),
        memo: g("payout", "memo"),
        keep_address: g("payout", "keep_address"),
        sweep: toml_get(&text, "payout", "sweep").is_none_or(|v| v == "true"),
        delay_minutes: toml_get(&text, "payout", "delay_minutes").and_then(|v| v.parse().ok()).unwrap_or(0),
        min_amount: toml_get(&text, "payout", "min_amount").unwrap_or_else(|| "0".into()),
        max_fee: toml_get(&text, "payout", "max_fee").unwrap_or_else(|| "1".into()),
        phrase,
    })
}

/// Write a file as the account (so a link it planted can't redirect a root write), 0600.
pub(crate) async fn write_as(a: &Account, path: &Path, content: &str) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let p = path.display().to_string();
    let mut c = as_user(a, "", "/bin/sh", &["-c", r#"umask 077 && cat > "$1.sm-new" && chmod 600 "$1.sm-new" && mv -f "$1.sm-new" "$1""#, "write", &p]);
    c.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
    let mut child = Command::from(c).kill_on_drop(true).spawn().context("running runuser")?;
    let mut stdin = child.stdin.take().context("no stdin")?;
    stdin.write_all(content.as_bytes()).await?;
    drop(stdin);
    let o = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output()).await.context("timed out")??;
    if !o.status.success() {
        bail!("couldn't write {}: {}", path.display(), String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(())
}

pub fn check_settings(s: &IceTbwSettings) -> Result<()> {
    if !tbw_api_ok(&s.api) {
        bail!("the API must be an http(s) address");
    }
    if !tbw_name_ok(&s.name) {
        bail!("the validator is a name (letters, digits, . _ -) or a tice1 address");
    }
    if s.memo.len() > 255 || s.memo.chars().any(char::is_control) {
        bail!("the memo is one line of at most 255 bytes");
    }
    if !s.keep_address.is_empty() && !tice_ok(&s.keep_address) {
        bail!("the keep address must be a tice1 address, or empty");
    }
    if s.delay_minutes > 720 {
        bail!("the delay is at most 720 minutes");
    }
    if !amount_ok(&s.min_amount) || !amount_ok(&s.max_fee) {
        bail!("amounts are ROOT, like 0 or 0.25");
    }
    if s.max_fee.trim_matches(|c| c == '0' || c == '.').is_empty() {
        bail!("the maximum fee must be above zero");
    }
    Ok(())
}

/// Save the settings into ~/.root-tbw/config.toml, changing only their lines.
pub async fn set_settings(st: &State, user: &str, s: &IceTbwSettings) -> Result<String> {
    check_settings(s)?;
    if st.mock {
        let mut m = st.mock_tbw.lock().unwrap();
        *m = IceTbwSettings { phrase: m.phrase, ..s.clone() };
        return Ok("Saved".into());
    }
    let a = account(user)?;
    let (cfg, _) = tbw_install(&a).with_context(|| format!("root-tbw isn't installed for {}", a.name))?;
    let mut t = read_plain(&cfg).context("can't read root-tbw's config")?;
    t = toml_set(&t, "network", "api", Some(&toml_str(&s.api)));
    t = toml_set(&t, "validator", "name", Some(&toml_str(&s.name)));
    t = toml_set(&t, "payout", "enabled", Some(if s.enabled { "true" } else { "false" }));
    t = toml_set(&t, "payout", "memo", Some(&toml_str(&s.memo)));
    t = toml_set(&t, "payout", "keep_address", (!s.keep_address.is_empty()).then(|| toml_str(&s.keep_address)).as_deref());
    t = toml_set(&t, "payout", "sweep", Some(if s.sweep { "true" } else { "false" }));
    t = toml_set(&t, "payout", "delay_minutes", Some(&s.delay_minutes.to_string()));
    t = toml_set(&t, "payout", "min_amount", Some(&toml_str(&s.min_amount)));
    t = toml_set(&t, "payout", "max_fee", Some(&toml_str(&s.max_fee)));
    write_as(&a, &cfg, &t).await?;
    Ok("Saved".into())
}

/// A recovery phrase as root-tbw wants it: 12 to 24 lowercase words, single spaces.
pub fn normalize_phrase(p: &str) -> Result<String> {
    let words: Vec<String> = p.split_whitespace().map(str::to_lowercase).collect();
    if ![12, 15, 18, 21, 24].contains(&words.len()) || words.iter().any(|w| !w.bytes().all(|b| b.is_ascii_lowercase())) {
        bail!("a recovery phrase is 12 to 24 words of letters (usually 24)");
    }
    Ok(words.join(" "))
}

/// Write the payout address's phrase into root-tbw's secret file (as the account, 0600).
pub async fn set_phrase(st: &State, user: &str, phrase: &str) -> Result<String> {
    let p = normalize_phrase(phrase)?;
    if st.mock {
        st.mock_tbw.lock().unwrap().phrase = true;
        return Ok("Saved the recovery phrase".into());
    }
    let a = account(user)?;
    let (cfg, _) = tbw_install(&a).with_context(|| format!("root-tbw isn't installed for {}", a.name))?;
    let text = read_plain(&cfg).context("can't read root-tbw's config")?;
    let path = tbw_secret_path(&cfg, &text)?;
    write_as(&a, &path, &format!("# 24-word recovery phrase of the payout address (written by Server Manager)\nphrase = {}\n", toml_str(&p))).await?;
    Ok("Saved the recovery phrase".into())
}

/// The last update check, and a new one in the background when it's due (or a job ran since).
async fn tbw_update(st: &'static State, a: &Account, bin: &Path) -> TbwUpd {
    let last = st.tbw_upd.lock().unwrap().get(&a.name).cloned();
    let job_at = NETS.iter().filter_map(|n| std::fs::metadata(job_log(st, &a.name, n.name)).and_then(|m| m.modified()).ok()).max();
    let stale = match &last {
        None => true,
        Some((t, _)) => t.elapsed().map_or(true, |e| e > TBW_UPD_EVERY) || job_at.is_some_and(|j| j > *t),
    };
    let mut running = false;
    for n in NETS {
        running |= unit_running(&job_unit(&a.name, n.name)).await;
    }
    if stale && !running {
        let (a2, bin) = (a.clone(), bin.display().to_string());
        spawn_once(st, format!("{}/tbw-update", a.name), async move {
            let at = SystemTime::now();
            let c = as_user(&a2, "", &bin, &["upgrade", "--check"]);
            let u = match output(c, Duration::from_secs(60)).await {
                Ok(o) => {
                    let mut u = parse_tbw_check(&strip_ansi(&String::from_utf8_lossy(&o.stdout)));
                    if !o.status.success() || u.latest.is_empty() {
                        u.error = tbw_error(&String::from_utf8_lossy(&o.stderr));
                    }
                    u
                }
                Err(e) => TbwUpd { error: format!("{e:#}"), ..Default::default() },
            };
            st.tbw_upd.lock().unwrap().insert(a2.name.clone(), (at, TbwUpd { at: now(), ..u }));
        });
    }
    last.map(|l| l.1).unwrap_or_default()
}

/// `root-tbw upgrade --check`: "installed  0.1.1", "latest     0.1.2 (v0.1.2)", then
/// "an upgrade is available…" or "up to date".
pub(crate) fn parse_tbw_check(text: &str) -> TbwUpd {
    let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)).and_then(|r| r.split_whitespace().next()).unwrap_or("").to_string();
    TbwUpd { version: field("installed"), latest: field("latest"), update: text.contains("an upgrade is available"), ..Default::default() }
}
