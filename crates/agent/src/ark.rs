//! ARK Core v3 nodes run by core-control (a clone in ~/core-control, Core's relay and forger
//! in pm2 under the account) and core3-tbw (~/core3-tbw: two pm2 scripts, `tbw` and `pay`,
//! with a SQLite database), the validator's reward sharing.
//!
//! As on the Mainsail page, core-control's commands run as jobs under the account, never as
//! root; root only reads (pm2's list as the account, the relay's API, api.ark.io, the logs,
//! core3-tbw's database read-only as the account). Core is never restarted by the page on its
//! own: a restart costs a round of syncing, so only the Restart buttons do it. The forging
//! passphrase goes to core-control on stdin through a file in /run only the account can read,
//! and is never logged or sent back; core3-tbw's passphrases are never read out of its config.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use proto::{ArkNode, ArkOverview, C3Block, C3Paid, C3Payee, C3Run, C3Tbw, C3TbwConfig, C3TbwStatus, C3Voter, IceJob, IceLogLine, IceVersion, MsCheck, MsConsensus, MsGateway, MsProcess, MsUpdates, MsValidator};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::gateway::{self, Chain};
use crate::joblog::{self, ARG};
use crate::iceroot::{Account, EXIT_MARK, STEP_FN, TITLE_MARK, candidates, now, output, parse_job, peers, read_plain, runuser, safe, space, strip_ansi, unit_running};
use crate::mainsail::{conf_get, curl, cursor_ok, git_branch, journal, pm2_line, read_tail, unit_running_sync};
use crate::{mainsail, software};

const TOOL_DIR: &str = "core-control";
const TBW_DIRS: [&str; 2] = ["core3-tbw", "core3_tbw"];
/// How much later than due a read may be before its last value counts as old.
const GRACE: Duration = Duration::from_secs(30);
const HEIGHT_EVERY: Duration = Duration::from_secs(4);
const NET_EVERY: Duration = Duration::from_secs(10);
const PM2_EVERY: Duration = Duration::from_secs(5);
const VALIDATOR_EVERY: Duration = Duration::from_secs(20);
const CONSENSUS_EVERY: Duration = Duration::from_secs(30);
const CONFIG_EVERY: Duration = Duration::from_secs(3600);
const SIZE_EVERY: Duration = Duration::from_secs(600);
const UPDATES_EVERY: Duration = Duration::from_secs(1800);
const TBW_EVERY: Duration = Duration::from_secs(30);
/// The newest blocks the Consensus tile looks at.
const CONSENSUS_BLOCKS: u64 = 100;
/// ARK's forging validators and block time, until the node's configuration says.
const ACTIVE: u32 = 51;
const BLOCK_TIME: i64 = 8;
/// Core v3's epoch (2017-03-21 13:00:00 UTC), mainnet and devnet: block times count from it.
const EPOCH: i64 = 1_490_101_200;

fn public_api(network: &str) -> &'static str {
    match network {
        "devnet" => "https://dapi.ark.io/api",
        _ => "https://api.ark.io/api",
    }
}

pub type MockJob = (Instant, i64, Vec<String>);

pub struct State {
    pub mock: bool,
    cache: Mutex<HashMap<String, (Instant, Value)>>,
    busy: Mutex<std::collections::HashSet<String>>,
    jobs_dir: PathBuf,
    names_file: PathBuf,
    pub mock_jobs: Mutex<HashMap<String, MockJob>>,
    pub mock_ran: Mutex<Vec<Vec<String>>>,
    pub mock_names: Mutex<HashMap<String, String>>,
    /// Per account: delegates.json's change time, whether it holds a passphrase, and its
    /// public key (never the passphrase).
    keys: Mutex<HashMap<String, (SystemTime, bool, String)>>,
}

impl State {
    pub fn new(mock: bool, state_dir: Option<&Path>) -> Self {
        let dir = state_dir.map(Path::to_path_buf).unwrap_or_else(|| std::env::temp_dir().join("server-manager-mock"));
        State {
            mock,
            cache: Default::default(),
            busy: Default::default(),
            jobs_dir: dir.join("ark"),
            names_file: dir.join("ark-validators.json"),
            mock_jobs: Default::default(),
            mock_ran: Default::default(),
            mock_names: Default::default(),
            keys: Default::default(),
        }
    }

    /// The last value of a background read, and a new read when it's due.
    fn bg<T, F>(&'static self, key: String, every: Duration, f: F) -> Option<T>
    where
        T: Serialize + DeserializeOwned,
        F: std::future::Future<Output = T> + Send + 'static,
    {
        let last = self.cache.lock().unwrap().get(&key).cloned();
        if last.as_ref().is_none_or(|l| l.0.elapsed() >= every) && self.busy.lock().unwrap().insert(key.clone()) {
            tokio::spawn(async move {
                let v = serde_json::to_value(f.await).unwrap_or(Value::Null);
                self.cache.lock().unwrap().insert(key.clone(), (Instant::now(), v));
                self.busy.lock().unwrap().remove(&key);
            });
        }
        last.and_then(|l| serde_json::from_value(l.1).ok())
    }

    /// Is the last value too old to judge by (or not there yet)? Reads stop while nobody looks at
    /// the page, so its first answer holds what was true back then.
    fn old(&self, key: &str, every: Duration) -> bool {
        self.cache.lock().unwrap().get(key).is_none_or(|l| l.0.elapsed() > every + GRACE)
    }

    fn forget(&self, user: &str) {
        let p = format!("{user}/");
        self.cache.lock().unwrap().retain(|k, _| !k.starts_with(&p));
    }
}

fn tool_script(a: &Account) -> PathBuf {
    a.home.join(TOOL_DIR).join("ccontrol.sh")
}

fn project_conf(a: &Account) -> String {
    read_plain(&a.home.join(TOOL_DIR).join("project.conf")).unwrap_or_default()
}

/// Core's config folder: ~/.config/<name>-core/<network>.
fn config_dir(a: &Account, conf: &str) -> PathBuf {
    let name = Some(conf_get(conf, "name")).filter(|s| !s.is_empty()).unwrap_or_else(|| "ark".into());
    let net = Some(conf_get(conf, "network")).filter(|s| !s.is_empty()).unwrap_or_else(|| "mainnet".into());
    a.home.join(format!(".config/{name}-core/{net}"))
}

/// Accounts with a Core v3 node: core-control's clone for Core (project name "ark", not
/// Mainsail), or Core's config.
fn nodes_here() -> Vec<Account> {
    candidates()
        .into_iter()
        .filter(|a| {
            let conf = project_conf(a);
            let name = conf_get(&conf, "name");
            (!conf.is_empty() && name != "mainsail" && !name.is_empty()) || a.home.join(".config/ark-core/mainnet/delegates.json").is_file()
        })
        .collect()
}

/// Core's package.json: the npm install (yarn global) or the git clone.
fn core_version(a: &Account, conf: &str) -> String {
    let name = Some(conf_get(conf, "name")).filter(|s| !s.is_empty()).unwrap_or_else(|| "ark".into());
    let paths = [a.home.join(".config/yarn/global/node_modules/@arkecosystem/core/package.json"), a.home.join(format!("{name}-core/packages/core/package.json")), a.home.join("ark-core/packages/core/package.json")];
    paths.iter().find_map(|p| read_plain(p)).and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v["version"].as_str().map(str::to_string)).unwrap_or_default()
}

/// The account's environment for core-control, pm2, psql and python.
fn env(a: &Account) -> Vec<String> {
    let home = a.home.display().to_string();
    let run = format!("/run/user/{}", a.uid);
    vec![
        format!("HOME={home}"),
        format!("USER={}", a.name),
        format!("LOGNAME={}", a.name),
        "SHELL=/bin/bash".into(),
        format!("PATH={home}/.local/bin:{home}/.yarn/bin:{home}/.config/yarn/global/node_modules/.bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"),
        "LANG=C.UTF-8".into(),
        format!("XDG_RUNTIME_DIR={run}"),
    ]
}

fn run_as(a: &Account, prog: &str, args: &[&str]) -> std::process::Command {
    let mut c = std::process::Command::new(runuser());
    c.args(["-u", &a.name, "--", "/usr/bin/env", "-i"]).args(env(a)).arg(prog).args(args).current_dir(&a.home).env_clear();
    c
}

/// api.ark.io answers about one request in four with a Cloudflare 502 at times: retried.
async fn get(url: &str) -> Result<Value> {
    let mut last = None;
    for wait in [0, 400, 1500] {
        if wait > 0 {
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
        match curl(&[url], None).await {
            Ok(v) => return Ok(v),
            Err(e) => {
                let s = format!("{e:#}");
                let again = ["502", "503", "504", "429"].iter().any(|c| s.contains(c)) || s.to_lowercase().contains("too many");
                last = Some(e);
                if !again {
                    break;
                }
            }
        }
    }
    Err(last.unwrap())
}

// ---------- overview ----------

/// `ms` keeps ark-gateway's reads: one per server, whichever page shows it.
pub async fn overview(st: &'static State, ms: &'static mainsail::State, sw: &'static software::State) -> ArkOverview {
    let job = software::job(sw).filter(|j| gateway::is_job(j) && (st.mock || gateway::here(Chain::Core)));
    if st.mock {
        return crate::mock_ark::overview(st, job);
    }
    let gateway = gateway::read(ms, Chain::Core, job.as_ref().is_some_and(|j| j.running));
    let mut o = ArkOverview { accounts: candidates().into_iter().map(|a| a.name).collect(), jobs: jobs(st).await, job, gateway, ..Default::default() };
    let pm2: HashMap<String, Option<HashMap<String, MsProcess>>> = candidates().into_iter().map(|a| (a.name.clone(), pm2_list(st, &a))).collect();
    o.tbw = tbw_all(st, &pm2);
    let names = names(st);
    for a in nodes_here() {
        let tbw = o.tbw.iter().find(|t| t.user == a.name);
        let list = pm2.get(&a.name).cloned().flatten();
        // The page shows ark-gateway, one for the whole server, with the first node.
        let gw = o.gateway.as_ref().filter(|_| o.nodes.is_empty());
        let n = node(st, &a, list, tbw, gw, names.get(&a.name).cloned().unwrap_or_default()).await;
        o.nodes.push(n);
    }
    for t in o.tbw.iter_mut() {
        let (Some(n), Some(c)) = (o.nodes.iter().find(|n| n.user == t.user), t.config.as_ref()) else { continue };
        let Some(addr) = n.validator.as_ref().map(|v| v.address.clone()).filter(|a| !a.is_empty()) else { continue };
        let api = if n.height.is_some() { format!("http://127.0.0.1:{}/api", n.api_port) } else { public_api(&n.network).to_string() };
        let key = format!("{}/tbw-paid/{addr}", t.user);
        let (msg, keep) = (c.message.clone(), c.keep.iter().map(|k| k.1.clone()).collect::<Vec<_>>());
        let r: Option<std::result::Result<C3Paid, String>> = st.bg(key.clone(), PAID_EVERY, async move { paid(&api, &addr, &msg, &keep).await.map_err(|e| format!("{e:#}")) });
        t.paid_updating = st.old(&key, PAID_EVERY);
        match r {
            Some(Ok(p)) => t.paid = Some(p),
            Some(Err(e)) => t.paid_error = format!("couldn't read the payouts from the chain: {e}"),
            None => {}
        }
    }
    o
}

/// How often the payouts are read from the chain, and how far back.
const PAID_EVERY: Duration = Duration::from_secs(300);
const PAID_DAYS: i64 = 30;
/// Transactions this close together belong to one payout run.
const RUN_GAP: i64 = 1800;

/// The wallet's sent transactions over the last PAID_DAYS (at most 500), as payout runs.
async fn paid(api: &str, addr: &str, message: &str, keep: &[String]) -> Result<C3Paid> {
    let since = now() - PAID_DAYS * 86400;
    let mut txs = vec![];
    for page in 1..=5 {
        let v = get(&format!("{api}/wallets/{addr}/transactions/sent?limit=100&page={page}&orderBy=timestamp:desc")).await?;
        let data = v["data"].as_array().cloned().unwrap_or_default();
        let done = data.len() < 100 || data.last().and_then(|t| t["timestamp"]["unix"].as_i64()).is_some_and(|t| t < since);
        txs.extend(data);
        if done {
            break;
        }
    }
    Ok(paid_from(&txs, message, keep, since))
}

/// Payout runs from sent transactions (Core v3 API shape): multipayments, and transfers with
/// core3-tbw's message; transactions under RUN_GAP apart are one run.
pub fn paid_from(txs: &[Value], message: &str, keep: &[String], since: i64) -> C3Paid {
    let amt = |v: &Value| num_str(v).parse::<u128>().unwrap_or(0);
    // (unix, payments as (address, arktoshi)), newest first.
    let mut sent: Vec<(i64, Vec<(String, u128)>)> = txs
        .iter()
        .filter(|t| t["typeGroup"].as_u64().unwrap_or(1) == 1)
        .filter_map(|t| {
            let at = t["timestamp"]["unix"].as_i64()?;
            let pays = match t["type"].as_u64()? {
                6 => t["asset"]["payments"].as_array()?.iter().map(|p| (p["recipientId"].as_str().unwrap_or("").to_string(), amt(&p["amount"]))).collect(),
                0 if !message.is_empty() && t["vendorField"].as_str() == Some(message) => vec![(t["recipient"].as_str().unwrap_or("").to_string(), amt(&t["amount"]))],
                _ => return None,
            };
            Some((at, pays))
        })
        .collect();
    sent.sort_by(|a, b| b.0.cmp(&a.0));
    struct Run { at: i64, first: i64, txs: i64, pays: Vec<(String, u128)> }
    let mut runs: Vec<Run> = vec![];
    for (at, pays) in sent {
        match runs.last_mut() {
            Some(r) if r.first - at <= RUN_GAP => {
                r.first = at;
                r.txs += 1;
                r.pays.extend(pays);
            }
            _ => runs.push(Run { at, first: at, txs: 1, pays }),
        }
    }
    let is_keep = |a: &str| keep.iter().any(|k| k == a);
    let mut p = C3Paid { days: PAID_DAYS, ..Default::default() };
    let (mut voters, mut kept) = (0u128, 0u128);
    let mut period: HashMap<String, u128> = HashMap::new();
    for r in runs.iter().filter(|r| r.at >= since) {
        p.run_count += 1;
        for (a, x) in &r.pays {
            if is_keep(a) {
                kept += x;
            } else {
                voters += x;
                *period.entry(a.clone()).or_default() += x;
            }
        }
    }
    (p.to_voters, p.kept) = (voters.to_string(), kept.to_string());
    if let Some(r) = runs.first() {
        let mut by: HashMap<&str, u128> = HashMap::new();
        for (a, x) in r.pays.iter().filter(|(a, _)| !is_keep(a)) {
            *by.entry(a.as_str()).or_default() += x;
        }
        let mut last: Vec<(String, u128)> = by.into_iter().map(|(a, x)| (a.to_string(), x)).collect();
        p.voters_last = last.len() as i64;
        last.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        p.top = last.into_iter().take(5).map(|(a, x)| C3Payee { period: period.get(&a).copied().unwrap_or(x).to_string(), last: x.to_string(), address: a }).collect();
    }
    p.runs = runs
        .iter()
        .take(5)
        .map(|r| {
            let total: u128 = r.pays.iter().map(|x| x.1).sum();
            let k: u128 = r.pays.iter().filter(|x| is_keep(&x.0)).map(|x| x.1).sum();
            C3Run { at: r.at * 1000, payments: r.pays.len() as i64, txs: r.txs, total: total.to_string(), kept: k.to_string() }
        })
        .collect();
    p
}

/// The account's pm2 processes (Core's and core3-tbw's), read in the background: None while
/// the first list is on its way, Some(empty) when pm2 isn't running.
fn pm2_list(st: &'static State, a: &Account) -> Option<HashMap<String, MsProcess>> {
    if !pm2_alive(a) {
        return Some(HashMap::new());
    }
    let a2 = a.clone();
    st.bg(format!("{}/pm2", a.name), PM2_EVERY, async move { pm2_processes(&a2).await })
}

fn pm2_alive(a: &Account) -> bool {
    read_plain(&a.home.join(".pm2/pm2.pid")).and_then(|p| p.trim().parse::<u32>().ok()).is_some_and(|p| Path::new(&format!("/proc/{p}")).exists())
}

/// `pm2 jlist` as the account; only some fields are kept (the list carries the environment).
async fn pm2_processes(a: &Account) -> HashMap<String, MsProcess> {
    let Ok(o) = output(run_as(a, "/bin/sh", &["-c", "exec pm2 jlist"]), Duration::from_secs(15)).await else { return HashMap::new() };
    let text = String::from_utf8_lossy(&o.stdout);
    let Some(start) = text.find('[') else { return HashMap::new() };
    let list: Vec<Value> = serde_json::from_str(&text[start..]).unwrap_or_default();
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    list.iter()
        .filter_map(|p| {
            let e = &p["pm2_env"];
            Some((
                p["name"].as_str()?.to_string(),
                MsProcess {
                    status: e["status"].as_str().unwrap_or("").to_string(),
                    pid: p["pid"].as_u64().unwrap_or(0) as u32,
                    since: e["pm_uptime"].as_i64().map(|ms| ms / 1000).unwrap_or(0),
                    restarts: e["restart_time"].as_u64().unwrap_or(0) as u32,
                    memory: p["monit"]["memory"].as_u64().unwrap_or(0),
                    cpu: (p["monit"]["cpu"].as_f64().unwrap_or(0.0) / cores) as f32,
                    version: e["version"].as_str().unwrap_or("").to_string(),
                },
            ))
        })
        .collect()
}

async fn node(st: &'static State, a: &Account, pm2: Option<HashMap<String, MsProcess>>, tbw: Option<&C3Tbw>, gw: Option<&MsGateway>, page_name: String) -> ArkNode {
    let conf = project_conf(a);
    let name = Some(conf_get(&conf, "name")).filter(|s| !s.is_empty()).unwrap_or_else(|| "ark".into());
    let port = |k: &str, d: u16| conf_get(&conf, k).parse().unwrap_or(d);
    let (p2p, api_port) = (port("p2p_port", 4001), port("api_port", 4003));
    let mut n = ArkNode {
        user: a.name.clone(),
        network: Some(conf_get(&conf, "network")).filter(|s| !s.is_empty()).unwrap_or_else(|| "mainnet".into()),
        tool: tool_script(a).is_file(),
        tool_version: conf_get(&conf, "version"),
        tool_branch: git_branch(&a.home.join(TOOL_DIR)),
        core_version: core_version(a, &conf),
        p2p_port: p2p,
        api_port,
        ..Default::default()
    };
    (n.peers_in, n.peers_out) = peers(p2p);
    (n.disk_total, n.disk_free) = space(&a.home);
    let k = |s: &str| format!("{}/{s}", a.name);
    match pm2 {
        None => n.checking = true,
        Some(list) => {
            n.pm2 = pm2_alive(a);
            n.relay = list.get(&format!("{name}-relay")).cloned();
            n.forger = list.get(&format!("{name}-forger")).cloned();
            if n.pm2 && st.old(&k("pm2"), PM2_EVERY) {
                n.updating.push("process".into());
            }
        }
    }
    let local = format!("http://127.0.0.1:{api_port}/api");
    let l2 = local.clone();
    let h: Option<(Option<u64>, Option<bool>, String)> = st.bg(k("height"), HEIGHT_EVERY, async move {
        match curl(&[&format!("{l2}/node/status")], None).await {
            Ok(v) => (v["data"]["now"].as_u64(), v["data"]["synced"].as_bool(), String::new()),
            Err(e) => (None, None, format!("the relay's API on port {api_port} doesn't answer: {e:#}")),
        }
    });
    if let Some((h, s, e)) = h {
        (n.height, n.synced, n.height_error) = (h, s, e);
    }
    (n.secret, n.node_key) = node_key(st, a, &config_dir(a, &conf));
    let db = read_plain(&config_dir(a, &conf).join(".env")).map(|t| conf_get(&t, "CORE_DB_DATABASE")).filter(|d| !d.is_empty()).unwrap_or_else(|| format!("{name}_{}", n.network));
    if db.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        let a2 = a.clone();
        n.data_size = st.bg(k("size"), SIZE_EVERY, async move { db_size(&a2, &db).await }).flatten();
    }

    let public = public_api(&n.network);
    n.net_height = st.bg(format!("net/{}", n.network), NET_EVERY, async move { get(&format!("{public}/blockchain")).await.ok().and_then(|v| v["data"]["block"]["height"].as_u64()) }).flatten();
    if st.old(&k("height"), HEIGHT_EVERY) || st.old(&format!("net/{}", n.network), NET_EVERY) {
        n.updating.push("sync".into());
    }
    // The relay's own API when it answers (no limits), else the public one.
    let api: String = if n.height.is_some() { local } else { public.to_string() };

    let tbw_name = tbw.and_then(|t| t.config.as_ref()).map(|c| c.delegate.clone()).filter(|s| !s.is_empty() && s != "delegate");
    let by_key = !n.node_key.is_empty();
    let id = if by_key {
        n.node_key.clone()
    } else if let Some(t) = &tbw_name {
        t.clone()
    } else {
        page_name.clone()
    };
    n.validator_source = if by_key { "node" } else if tbw_name.is_some() { "core3-tbw" } else if !page_name.is_empty() { "page" } else { "" }.into();
    n.validator_name = if by_key { String::new() } else { id.clone() };
    if !id.is_empty() && name_ok(&id) {
        let (api2, id2) = (api.clone(), id.clone());
        let vkey = k(&format!("validator/{id}"));
        let r: Option<(Option<MsValidator>, String)> = st.bg(vkey.clone(), VALIDATOR_EVERY, async move {
            match validator(&api2, &id2).await {
                Ok(v) => (v, String::new()),
                Err(e) => (None, format!("{e:#}")),
            }
        });
        if st.old(&vkey, VALIDATOR_EVERY) {
            n.updating.push("validator".into());
        }
        if let Some((v, e)) = r {
            if let Some(v) = &v {
                n.validator_name = if v.name.is_empty() { v.address.clone() } else { v.name.clone() };
            } else if by_key && e.is_empty() {
                n.validator_error = "this node's forging passphrase isn't a registered validator's".into();
            }
            if let (Some(v), Some(t)) = (&v, &tbw_name)
                && !t.eq_ignore_ascii_case(&v.name)
                && !t.eq_ignore_ascii_case(&v.address)
            {
                n.tbw_mismatch = format!("core3-tbw pays for {t}, but this node forges for {}", if v.name.is_empty() { &v.address } else { &v.name });
            }
            n.validator = v;
            if !e.is_empty() {
                n.validator_error = e;
            }
        }
    }

    let top = n.height.or(n.net_height);
    if let Some(top) = top {
        let ckey = format!("consensus/{}", n.network);
        let gkey = format!("{ckey}/config");
        let cfg = st.cache.lock().unwrap().get(&gkey).filter(|v| v.0.elapsed() < CONFIG_EVERY).and_then(|v| serde_json::from_value::<(u32, i64)>(v.1.clone()).ok());
        let api2 = api.clone();
        let raw: Option<(Option<(u32, i64)>, ConsensusRaw)> = st.bg(ckey.clone(), CONSENSUS_EVERY, consensus_raw(api2, top, cfg));
        if st.old(&ckey, CONSENSUS_EVERY) {
            n.updating.push("consensus".into());
        }
        if let Some((c, raw)) = raw {
            if let Some(c) = c
                && cfg != Some(c)
            {
                st.cache.lock().unwrap().insert(gkey, (Instant::now(), json!(c)));
            }
            if let (Some((size, _)), Some(v)) = (c, n.validator.as_mut()) {
                v.active = size;
            }
            let key = n.validator.as_ref().map_or(String::new(), |v| v.public_key.clone());
            n.consensus = Some(consensus(&raw, &key));
        }
    }
    if n.tool {
        n.updates = updates(st, a).await;
    }
    n.checks = checks(&n, tbw, gw);
    n
}

/// The database's size, by psql as the account (Core's role is the account's).
async fn db_size(a: &Account, db: &str) -> Option<u64> {
    let q = format!("SELECT pg_database_size('{db}')");
    let o = output(run_as(a, "/usr/bin/psql", &["-X", "-d", db, "-tAc", &q]), Duration::from_secs(20)).await.ok()?;
    String::from_utf8_lossy(&o.stdout).trim().parse().ok()
}

/// A validator by public key, username or address, from Core's API: the wallet, its voters
/// and balance. None when the key or name isn't a validator's.
async fn validator(api: &str, id: &str) -> Result<Option<MsValidator>> {
    let d = match get(&format!("{api}/delegates/{id}")).await {
        Ok(v) => v,
        Err(e) if format!("{e:#}").contains("404") || format!("{e:#}").to_lowercase().contains("not found") => return Ok(None),
        Err(e) => return Err(anyhow::anyhow!("{id}: {e:#}")),
    };
    let mut v = parse_validator(&d["data"]);
    if let Ok(x) = get(&format!("{api}/delegates/{}/voters?limit=1", v.public_key)).await {
        v.voters = x["meta"]["totalCount"].as_u64().unwrap_or(0);
    }
    if let Ok(w) = get(&format!("{api}/wallets/{}", v.address)).await {
        v.balance = num_str(&w["data"]["balance"]);
    }
    Ok(Some(v))
}

fn num_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => "0".into(),
    }
}

/// Core v3's `/delegates/{id}`.
pub fn parse_validator(d: &Value) -> MsValidator {
    MsValidator {
        name: d["username"].as_str().unwrap_or("").to_string(),
        address: d["address"].as_str().unwrap_or("").to_string(),
        public_key: d["publicKey"].as_str().unwrap_or("").to_string(),
        rank: d["rank"].as_u64().map(|r| r as u32),
        resigned: d["isResigned"].as_bool().unwrap_or(false),
        votes: num_str(&d["votes"]),
        balance: "0".into(),
        forged: num_str(&d["forged"]["total"]),
        voters: 0,
        produced: d["blocks"]["produced"].as_u64().unwrap_or(0),
        last_block: d["blocks"]["last"]["height"].as_u64(),
        last_block_at: d["blocks"]["last"]["timestamp"]["unix"].as_i64().map(|s| s * 1000),
        active: ACTIVE,
    }
}

/// delegates.json: whether it holds a forging passphrase, and that passphrase's public key
/// (secp256k1 of sha256(passphrase), compressed), which finds the validator on chain. Read
/// as root only when the file changes; the passphrase is never logged, kept or sent anywhere.
fn node_key(st: &State, a: &Account, cfg: &Path) -> (bool, String) {
    let path = cfg.join("delegates.json");
    let Some(mtime) = std::fs::symlink_metadata(&path).ok().filter(|m| m.file_type().is_file()).and_then(|m| m.modified().ok()) else {
        st.keys.lock().unwrap().remove(&a.name);
        return (false, String::new());
    };
    if let Some((t, has, k)) = st.keys.lock().unwrap().get(&a.name)
        && *t == mtime
    {
        return (*has, k.clone());
    }
    #[derive(Deserialize)]
    struct Delegates {
        #[serde(default)]
        secrets: Vec<zeroize::Zeroizing<String>>,
    }
    let text = zeroize::Zeroizing::new(read_plain(&path).unwrap_or_default());
    let d: Option<Delegates> = serde_json::from_str(&text).ok();
    let first = d.as_ref().and_then(|d| d.secrets.iter().find(|s| !s.trim().is_empty()));
    let has = first.is_some();
    let key = first.and_then(|p| public_key_hex(p)).unwrap_or_default();
    st.keys.lock().unwrap().insert(a.name.clone(), (mtime, has, key.clone()));
    (has, key)
}

/// The compressed secp256k1 public key (hex) of an ARK passphrase.
pub fn public_key_hex(passphrase: &str) -> Option<String> {
    use sha2::Digest;
    let digest = zeroize::Zeroizing::new(<[u8; 32]>::from(sha2::Sha256::digest(passphrase.as_bytes())));
    let sk = k256::SecretKey::from_slice(digest.as_ref()).ok()?;
    let pk = k256::elliptic_curve::sec1::ToEncodedPoint::to_encoded_point(&sk.public_key(), true);
    Some(pk.as_bytes().iter().map(|b| format!("{b:02x}")).collect())
}

/// The network's newest blocks and this round's validators.
#[derive(Serialize, Deserialize, Default)]
struct ConsensusRaw {
    /// (height, unix seconds, generator public key), newest first.
    blocks: Vec<(u64, i64, String)>,
    round: u64,
    round_block: u32,
    round_size: u32,
    block_time: i64,
    validators: Vec<String>,
    error: String,
}

/// The forging validators and block time (seconds), from the node's configuration.
async fn net_config(api: &str) -> Option<(u32, i64)> {
    let v = get(&format!("{api}/node/configuration")).await.ok()?;
    let c = &v["data"]["constants"];
    Some((c["activeDelegates"].as_u64().map_or(ACTIVE, |n| n as u32), c["blocktime"].as_i64().unwrap_or(BLOCK_TIME)))
}

async fn consensus_raw(api: String, top: u64, cfg: Option<(u32, i64)>) -> (Option<(u32, i64)>, ConsensusRaw) {
    let mut r = ConsensusRaw::default();
    let cfg = match cfg {
        Some(c) => Some(c),
        None => net_config(&api).await,
    };
    let (size, bt) = cfg.unwrap_or((ACTIVE, BLOCK_TIME));
    (r.round_size, r.block_time) = (size, bt);
    // A bounded height range: api.ark.io doesn't limit those, and the relay has no limits.
    let from = top.saturating_sub(CONSENSUS_BLOCKS - 1).max(1);
    match get(&format!("{api}/blocks?height.from={from}&height.to={top}&limit={CONSENSUS_BLOCKS}&orderBy=height:desc")).await {
        Ok(v) => {
            let mut b: Vec<(u64, i64, String)> = v["data"]
                .as_array()
                .map(|a| a.iter().filter_map(|b| Some((b["height"].as_u64()?, b["timestamp"]["unix"].as_i64().or_else(|| b["timestamp"]["epoch"].as_i64().map(|e| e + EPOCH))?, b["generator"]["publicKey"].as_str().unwrap_or("").to_string()))).collect())
                .unwrap_or_default();
            b.sort_by(|x, y| y.0.cmp(&x.0));
            r.blocks = b;
        }
        Err(e) => r.error = format!("{e:#}"),
    }
    if let Some(&(h, ..)) = r.blocks.first()
        && size > 0
    {
        r.round = (h - 1) / size as u64 + 1;
        r.round_block = ((h - 1) % size as u64 + 1) as u32;
        if let Ok(v) = get(&format!("{api}/rounds/{}/delegates", r.round)).await {
            r.validators = v["data"].as_array().map(|a| a.iter().filter_map(|x| x["publicKey"].as_str().map(str::to_string)).collect()).unwrap_or_default();
        }
    }
    (cfg, r)
}

/// The Consensus tile: Core v3 forges one block per slot, so a gap between two blocks is
/// slots no validator filled (missed). `first_try` = blocks forged in the slot right after
/// the block before them.
fn consensus(raw: &ConsensusRaw, key: &str) -> MsConsensus {
    let b = &raw.blocks;
    let bt = raw.block_time.max(1);
    let mut c = MsConsensus { round: raw.round, round_block: raw.round_block, round_size: raw.round_size, blocks: b.len() as u32, error: raw.error.clone(), ..Default::default() };
    for w in b.windows(2) {
        let gap = ((w[0].1 - w[1].1) as f64 / bt as f64).round() as i64 - 1;
        if gap > 0 {
            c.missed += gap as u32;
        } else {
            c.first_try += 1;
        }
    }
    if b.len() > 1 {
        c.block_time_ms = ((b[0].1 - b[b.len() - 1].1).max(0) * 1000 / (b.len() as i64 - 1)) as u64;
    }
    if !key.is_empty() {
        c.produced = b.iter().filter(|x| x.2 == key).count() as u32;
        c.in_round = (!raw.validators.is_empty()).then(|| raw.validators.iter().any(|v| v == key));
    }
    c
}

/// `ccontrol update check`, every half hour and after a job.
async fn updates(st: &'static State, a: &Account) -> Option<MsUpdates> {
    let key = format!("{}/updates", a.name);
    let job_at = std::fs::metadata(job_log(st, &a.name)).and_then(|m| m.modified()).ok();
    let cached_at = st.cache.lock().unwrap().get(&key).map(|c| c.0);
    if let (Some(j), Some(at)) = (job_at, cached_at)
        && SystemTime::now().duration_since(j).is_ok_and(|d| d < at.elapsed())
        && !unit_running_sync(&job_unit(&a.name))
    {
        st.cache.lock().unwrap().remove(&key);
    }
    let a2 = a.clone();
    st.bg(key, UPDATES_EVERY, async move {
        let c = run_as(&a2, "/bin/bash", &[&tool_script(&a2).display().to_string(), "update", "check"]);
        match output(c, Duration::from_secs(90)).await {
            Ok(o) => {
                let mut u = parse_updates(&strip_ansi(&String::from_utf8_lossy(&o.stdout)));
                if u.tool.state.is_empty() && u.core.state.is_empty() {
                    u.error = strip_ansi(&String::from_utf8_lossy(&o.stderr)).lines().rfind(|l| !l.trim().is_empty()).unwrap_or("no answer").trim().to_string();
                }
                MsUpdates { at: now(), ..u }
            }
            Err(e) => MsUpdates { at: now(), error: format!("{e:#}"), ..Default::default() },
        }
    })
}

/// "core-control v4.2 hash: 22688ef status: current", then Core's line: on the npm branch
/// "ark-core v3.9.1 remote: v3.9.2 status: stale", on the git branch
/// "ark-core v3.9.1 hash: 1a2b3c4 status: current" (no remote: there).
pub fn parse_updates(text: &str) -> MsUpdates {
    let mut u = MsUpdates::default();
    let state = |s: &str| if s == "stale" { "update" } else if s == "current" { "current" } else { "unknown" }.to_string();
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        let after = |k: &str| w.iter().position(|x| *x == k).and_then(|i| w.get(i + 1)).map(|s| s.to_string()).unwrap_or_default();
        if !l.contains("status:") {
            continue;
        }
        let st = after("status:");
        let installed = w.get(1).unwrap_or(&"").trim_start_matches('v').to_string();
        if w.first() == Some(&"core-control") {
            u.tool = IceVersion { installed: format!("{installed} ({})", after("hash:")), available: if st == "stale" { "newer commits".into() } else { String::new() }, state: state(&st), note: String::new() };
        } else {
            let remote = after("remote:").trim_start_matches('v').to_string();
            let available = if !remote.is_empty() { remote } else if st == "stale" { "newer commits".into() } else { String::new() };
            let installed = if l.contains("hash:") && !l.contains("remote:") { format!("{installed} ({})", after("hash:")) } else { installed };
            u.core = IceVersion { installed, available, state: state(&st), note: String::new() };
        }
    }
    u
}

/// What's wrong, worst first; one "ok" line when nothing is.
fn checks(n: &ArkNode, tbw: Option<&C3Tbw>, gw: Option<&MsGateway>) -> Vec<MsCheck> {
    let mut v = vec![];
    let mut add = |level: &str, text: String| v.push(MsCheck { level: level.into(), text });
    let old = |p: &str| n.updating.iter().any(|x| x == p);
    if !n.tool {
        add("warn", "core-control isn't in ~/core-control".into());
    }
    let online = |p: &Option<MsProcess>| p.as_ref().is_some_and(|p| p.status == "online");
    let active = n.validator.as_ref().is_some_and(|v| v.rank.is_some_and(|r| r <= v.active) && !v.resigned);
    if !n.checking && !old("process") {
        match &n.relay {
            _ if !n.pm2 => add("fail", "pm2 isn't running for this account".into()),
            None => add("fail", "the relay isn't in pm2's list".into()),
            Some(p) if p.status != "online" => add("fail", format!("the relay is {} in pm2", p.status)),
            _ => {}
        }
        if n.pm2 {
            match &n.forger {
                Some(p) if p.status != "online" && n.secret => add(if active { "fail" } else { "warn" }, format!("the forger is {} in pm2: no blocks are forged", p.status)),
                None if n.secret => add(if active { "fail" } else { "warn" }, "the forger isn't in pm2's list: no blocks are forged".into()),
                _ => {}
            }
        }
    }
    if online(&n.relay) && !old("process") {
        match (n.height, n.net_height) {
            _ if old("sync") => {}
            (None, _) => add("fail", n.height_error.clone()),
            (Some(h), Some(t)) if t > h + 20 => add("warn", format!("{} blocks behind the network", t - h)),
            _ if n.synced == Some(false) => add("warn", "the relay says it isn't synced".into()),
            _ => {}
        }
        if n.peers_in + n.peers_out == 0 {
            add("warn", format!("no peers: port {} (P2P) must be reachable from the internet", n.p2p_port));
        } else if n.peers_in == 0 && n.relay.as_ref().is_some_and(|p| p.since > 0 && now() - p.since > 900) {
            add("warn", format!("no inbound peers: port {} (P2P) may not be reachable from the internet", n.p2p_port));
        }
    }
    if old("validator") {
    } else if let Some(val) = &n.validator {
        if val.rank.is_none() {
            add("warn", format!("{} isn't a registered validator", n.validator_name));
        } else if val.resigned {
            add("warn", format!("{} has resigned", val.name));
        } else if active && !n.secret {
            add("fail", "active validator, but no forging passphrase is set: it can't forge".into());
        } else if let Some(at) = val.last_block_at.filter(|_| active)
            && now() - at / 1000 > 1800
        {
            add("warn", format!("no block from {} for {} min", val.name, (now() - at / 1000) / 60));
        }
    } else if !n.validator_error.is_empty() {
        add("warn", n.validator_error.clone());
    }
    if !n.tbw_mismatch.is_empty() && !old("validator") {
        add("warn", n.tbw_mismatch.clone());
    }
    if n.disk_total > 0 && n.disk_total.saturating_sub(n.disk_free) * 100 / n.disk_total > 90 {
        add("warn", "the disk is over 90% full".into());
    }
    if let Some(t) = tbw {
        match &t.tbw {
            _ if old("process") || n.checking => {}
            Some(p) if p.status == "online" => {}
            Some(p) => add("fail", format!("core3-tbw's tbw is {} in pm2: blocks aren't shared out", p.status)),
            None => add("warn", "core3-tbw's tbw isn't in pm2's list".into()),
        }
        match &t.pay {
            _ if old("process") || n.checking => {}
            Some(p) if p.status == "online" => {}
            Some(p) => add("warn", format!("core3-tbw's pay is {} in pm2: payouts aren't sent", p.status)),
            None => add("warn", "core3-tbw's pay isn't in pm2's list: payouts aren't sent".into()),
        }
        if !t.updating
            && !old("validator")
            && let Some(s) = &t.status
            && let Some(v) = &n.validator
            && let (Some(last), Some(at)) = (v.last_block, v.last_block_at)
            && s.last_height.is_some_and(|h| (h as u64) < last)
            && now() - at / 1000 > 2700
        {
            add("warn", format!("core3-tbw hasn't read the validator's blocks for {} min", (now() - at / 1000) / 60));
        }
        if !t.updating && !old("process") && t.status.as_ref().is_some_and(|s| s.staged > 0) && !t.pay.as_ref().is_some_and(|p| p.status == "online") {
            add("warn", "core3-tbw has payments waiting, but pay isn't running".into());
        }
        if !t.error.is_empty() && !t.updating {
            add("warn", format!("core3-tbw: {}", t.error));
        }
    }
    if let Some((level, text)) = gw.and_then(gateway::check) {
        add(level, text);
    }
    v.sort_by_key(|c| if c.level == "fail" { 0 } else { 1 });
    // Nothing wrong so far, but not all is read again yet: no verdict.
    if v.is_empty() && (n.updating.iter().any(|p| p != "consensus") || tbw.is_some_and(|t| t.updating) || gw.is_some_and(|g| g.updating)) {
        return v;
    }
    if v.is_empty() {
        v.push(MsCheck { level: "ok".into(), text: "Core is online and in sync".into() });
    }
    v
}

// ---------- validator names set on the page ----------

fn names(st: &State) -> HashMap<String, String> {
    if st.mock {
        return st.mock_names.lock().unwrap().clone();
    }
    std::fs::read_to_string(&st.names_file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// A username (lowercase letters, digits, _ . -), an address or a public key.
fn name_ok(n: &str) -> bool {
    let key = n.len() == 66 && (n.starts_with("02") || n.starts_with("03")) && n.bytes().all(|b| b.is_ascii_hexdigit());
    let addr = n.len() == 34 && n.bytes().all(|b| b.is_ascii_alphanumeric());
    key || addr || ((1..=20).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-!$&*@".contains(&b)))
}

pub fn set_name(st: &State, user: &str, name: &str) -> Result<String> {
    let name = name.trim();
    if !name.is_empty() && !name_ok(name) {
        bail!("a validator is a username (lowercase letters, digits, _), an address or a public key");
    }
    let mut m = names(st);
    if name.is_empty() {
        m.remove(user);
    } else {
        m.insert(user.to_string(), name.to_string());
    }
    if st.mock {
        *st.mock_names.lock().unwrap() = m;
    } else {
        account(user)?;
        std::fs::write(&st.names_file, serde_json::to_string_pretty(&m)?)?;
    }
    st.forget(user);
    Ok(if name.is_empty() { "Cleared".into() } else { format!("Showing {name}") })
}

// ---------- core3-tbw ----------

/// core3-tbw's folder under an account (~/core3-tbw, or ~/core3_tbw).
fn tbw_dir(a: &Account) -> Option<PathBuf> {
    TBW_DIRS.iter().map(|d| a.home.join(d)).find(|d| d.join("core/tbw.py").is_file())
}

/// The pm2 names of tbw.py and pay.py in apps.json (which isn't strict JSON: it has a
/// trailing comma), "tbw" and "pay" by default.
pub fn app_names(text: &str) -> (String, String) {
    let (mut tbw, mut pay) = ("tbw".to_string(), "pay".to_string());
    let mut name = String::new();
    for l in text.lines() {
        let val = |k: &str| l.trim().strip_prefix(&format!("\"{k}\"")).map(|r| r.trim().trim_start_matches(':').trim().trim_end_matches(',').trim().trim_matches('"').to_string());
        if let Some(n) = val("name") {
            name = n;
        } else if let Some(s) = val("script") {
            let ok = !name.is_empty() && name.len() <= 40 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
            if ok && s == "tbw.py" {
                tbw = name.clone();
            } else if ok && s == "pay.py" {
                pay = name.clone();
            }
        }
    }
    (tbw, pay)
}

/// config.ini's settings, without the passphrases (their values are never kept).
pub fn parse_config(text: &str) -> C3TbwConfig {
    let mut sec = String::new();
    let mut m: HashMap<(String, String), String> = HashMap::new();
    let mut pass = false;
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with('#') || l.starts_with(';') || l.is_empty() {
            continue;
        }
        if let Some(s) = l.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            sec = s.trim().to_lowercase();
            continue;
        }
        let Some((k, v)) = l.split_once('=').or_else(|| l.split_once(':')) else { continue };
        let k = k.trim().to_lowercase();
        if k == "passphrase" || k == "secondphrase" {
            if k == "passphrase" {
                let v = v.trim();
                pass = !v.is_empty() && v != "passphrase";
            }
            continue;
        }
        m.insert((sec.clone(), k), v.trim().to_string());
    }
    let g = |s: &str, k: &str| m.get(&(s.to_string(), k.to_string())).cloned().unwrap_or_default();
    let y = |s: &str, k: &str| g(s, k).eq_ignore_ascii_case("y");
    let pct = g("payment", "delegate_fee");
    let addr = g("payment", "delegate_fee_address");
    let keep = pct.split(',').map(str::trim).zip(addr.split(',').map(str::trim)).filter(|(p, a)| !p.is_empty() && !a.is_empty()).map(|(p, a)| (p.to_string(), a.to_string())).collect();
    C3TbwConfig {
        network: g("static", "network"),
        delegate: g("delegate", "delegate"),
        message: g("delegate", "message"),
        voter_share: g("delegate", "voter_share"),
        voter_cap: Some(g("delegate", "voter_cap")).filter(|v| !v.is_empty()).unwrap_or_else(|| g("delegate", "vote_cap")),
        voter_min: Some(g("delegate", "voter_min")).filter(|v| !v.is_empty()).unwrap_or_else(|| g("delegate", "vote_min")),
        whitelist: y("delegate", "whitelist"),
        blacklist: y("delegate", "blacklist"),
        interval: g("payment", "interval").parse().unwrap_or(0),
        multi: y("payment", "multi"),
        keep,
        donate: y("donate", "donate").then(|| g("donate", "donate_percent")),
        exchange: y("exchange", "exchange"),
        start_block: g("static", "start_block").parse().unwrap_or(0),
        passphrase: pass,
    }
}

/// Reads tbw.db read-only as the account, with the Python core3-tbw runs on: SQL sums, the
/// newest blocks, the top voters by unpaid balance, the payout runs (transactions sent less
/// than two hours apart are one run). Times stay as the database has them: block times in
/// seconds from Core's epoch, the rest local "YYYY-MM-DD HH:MM:SS", converted by Python.
const DB_SCRIPT: &str = r#"
import sqlite3, json, sys, time
c = sqlite3.connect('file:' + sys.argv[1] + '?mode=ro', uri=True, timeout=5)
q = lambda s: c.execute(s).fetchall()
def ts(s):
    try: return int(time.mktime(time.strptime(s[:19], '%Y-%m-%d %H:%M:%S')) * 1000)
    except Exception: return None
o = {}
o['stored'], o['since_height'], o['last_height'], o['last_ts'] = q("SELECT COUNT(*), MIN(height), MAX(height), MAX(timestamp) FROM blocks")[0]
o['processed'] = q("SELECT COUNT(*) FROM blocks WHERE processed_at IS NOT NULL")[0][0]
o['recent'] = [[h, t, str(r or 0), str(f or 0), p is not None] for h, t, r, f, p in q("SELECT height, timestamp, reward, totalFee, processed_at FROM blocks ORDER BY height DESC LIMIT 5")]
n, nu, u, p = q("SELECT COUNT(*), COALESCE(SUM(unpaid_bal > 0), 0), COALESCE(SUM(unpaid_bal), 0), COALESCE(SUM(paid_bal), 0) FROM voters")[0]
o['voters'], o['voters_unpaid'], o['unpaid'], o['paid'] = n, nu, str(u), str(p)
o['top'] = [[a, str(u or 0), str(p or 0), s or 0] for a, u, p, s in q("SELECT address, unpaid_bal, paid_bal, share FROM voters ORDER BY unpaid_bal DESC, paid_bal DESC LIMIT 5")]
keep = set(r[0] for r in q("SELECT address FROM delegate_rewards"))
ku, kp = q("SELECT COALESCE(SUM(unpaid_bal), 0), COALESCE(SUM(paid_bal), 0) FROM delegate_rewards")[0]
o['keep_unpaid'], o['keep_paid'] = str(ku), str(kp)
sn, stot = q("SELECT COUNT(*), COALESCE(SUM(payamt), 0) FROM staging WHERE processed_at IS NULL")[0]
o['staged'], o['staged_total'] = sn, str(stot)
runs = []
for at, addr, amt, tx in q("SELECT processed_at, address, CAST(amount AS INTEGER), id FROM transactions WHERE processed_at IS NOT NULL ORDER BY processed_at DESC LIMIT 200000"):
    t = ts(at) or 0
    if not runs or runs[-1]['first'] - t > 7200000:
        runs.append({'at': t, 'first': t, 'payments': 0, 'txs': set(), 'total': 0, 'kept': 0})
    r = runs[-1]
    r['first'] = t
    r['payments'] += 1
    r['txs'].add(tx)
    r['total'] += amt or 0
    if addr in keep: r['kept'] += amt or 0
o['run_count'] = len(runs)
o['tx_total'] = str(sum(r['total'] for r in runs))
o['runs'] = [[r['at'], r['payments'], len(r['txs']), str(r['total']), str(r['kept'])] for r in runs[:5]]
print(json.dumps(o))
"#;

/// Turns the script's output into the status the page shows.
pub fn parse_db(v: &Value) -> C3TbwStatus {
    let s = |x: &Value| num_str(x);
    let block_ms = |t: &Value| t.as_i64().map(|e| (e + EPOCH) * 1000);
    let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    C3TbwStatus {
        stored: v["stored"].as_i64().unwrap_or(0),
        processed: v["processed"].as_i64().unwrap_or(0),
        since_height: v["since_height"].as_i64(),
        last_height: v["last_height"].as_i64(),
        last_at: block_ms(&v["last_ts"]),
        recent: list("recent").iter().map(|b| C3Block { height: b[0].as_i64().unwrap_or(0), at: block_ms(&b[1]).unwrap_or(0), reward: s(&b[2]), fee: s(&b[3]), processed: b[4].as_bool().unwrap_or(false) }).collect(),
        voters: v["voters"].as_i64().unwrap_or(0),
        voters_unpaid: v["voters_unpaid"].as_i64().unwrap_or(0),
        unpaid: s(&v["unpaid"]),
        paid: s(&v["paid"]),
        keep_unpaid: s(&v["keep_unpaid"]),
        keep_paid: s(&v["keep_paid"]),
        top: list("top").iter().map(|x| C3Voter { address: x[0].as_str().unwrap_or("").into(), unpaid: s(&x[1]), paid: s(&x[2]), share: x[3].as_f64().unwrap_or(0.0) }).collect(),
        staged: v["staged"].as_i64().unwrap_or(0),
        staged_total: s(&v["staged_total"]),
        runs: list("runs").iter().map(|r| C3Run { at: r[0].as_i64().unwrap_or(0), payments: r[1].as_i64().unwrap_or(0), txs: r[2].as_i64().unwrap_or(0), total: s(&r[3]), kept: s(&r[4]) }).collect(),
        run_count: v["run_count"].as_i64().unwrap_or(0),
        tx_total: s(&v["tx_total"]),
    }
}

async fn read_db(a: &Account, db: &Path) -> (Option<C3TbwStatus>, String) {
    if !db.is_file() {
        return (None, "core3-tbw has no database yet (core/data/tbw.db): run it once".into());
    }
    let c = run_as(a, "/usr/bin/python3", &["-I", "-c", DB_SCRIPT, &db.display().to_string()]);
    match output(c, Duration::from_secs(30)).await {
        Ok(o) if o.status.success() => match serde_json::from_slice::<Value>(&o.stdout) {
            Ok(v) => (Some(parse_db(&v)), String::new()),
            Err(e) => (None, format!("couldn't read core3-tbw's database: {e}")),
        },
        Ok(o) => (None, format!("couldn't read core3-tbw's database: {}", String::from_utf8_lossy(&o.stderr).lines().rfind(|l| !l.trim().is_empty()).unwrap_or("python3 failed").trim())),
        Err(e) => (None, format!("couldn't run python3: {e:#}")),
    }
}

fn tbw_all(st: &'static State, pm2: &HashMap<String, Option<HashMap<String, MsProcess>>>) -> Vec<C3Tbw> {
    let mut out = vec![];
    for a in candidates() {
        let Some(dir) = tbw_dir(&a) else { continue };
        let (tn, pn) = app_names(&read_plain(&dir.join("core/apps.json")).unwrap_or_default());
        let list = pm2.get(&a.name).cloned().flatten().unwrap_or_default();
        let mut t = C3Tbw { user: a.name.clone(), dir: format!("~/{}", dir.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()), tbw: list.get(&tn).cloned(), pay: list.get(&pn).cloned(), ..Default::default() };
        t.config = read_plain(&dir.join("core/config/config.ini")).map(|text| parse_config(&zeroize::Zeroizing::new(text)));
        if t.config.is_none() {
            t.error = "core/config/config.ini is missing".into();
        }
        let (a2, db) = (a.clone(), dir.join("core/data/tbw.db"));
        let r: Option<(i64, Option<C3TbwStatus>, String)> = st.bg(format!("{}/tbw", a.name), TBW_EVERY, async move {
            let (s, e) = read_db(&a2, &db).await;
            (now(), s, e)
        });
        t.updating = st.old(&format!("{}/tbw", a.name), TBW_EVERY);
        if let Some((at, s, e)) = r {
            t.read_at = at;
            t.status = s;
            if t.error.is_empty() {
                t.error = e;
            }
        }
        out.push(t);
    }
    out
}

// ---------- jobs ----------

pub fn account(user: &str) -> Result<Account> {
    candidates().into_iter().find(|a| a.name == user).with_context(|| format!("{user} isn't a regular account with a login shell"))
}

fn job_unit(user: &str) -> String {
    format!("sm-ark-{}", safe(user))
}
fn job_log(st: &State, user: &str) -> PathBuf {
    st.jobs_dir.join(format!("{}.log", safe(user)))
}
fn secret_file(a: &Account) -> PathBuf {
    PathBuf::from(format!("/run/sm-ark-{}/passphrase", a.uid))
}

pub fn check_args(args: &[String]) -> Result<()> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let ok = match a.as_slice() {
        ["start" | "restart" | "stop" | "status", "relay" | "forger" | "all"] | ["restart", "safe"] => true,
        ["logs" | "secret-clear"] => true,
        ["update", "core" | "self" | "check"] => true,
        ["tbw", "start" | "stop" | "restart"] => true,
        ["gateway", x] => gateway::action_ok(x),
        _ => false,
    };
    if !ok {
        bail!("not a command this page runs: {}", args.join(" "));
    }
    Ok(())
}

pub fn title(args: &[String]) -> String {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let what = |w: &str| match w {
        "relay" => "the relay",
        "forger" => "the forger",
        _ => "Core",
    };
    match a.as_slice() {
        ["start", w] => format!("Start {}", what(w)),
        ["restart", "safe"] => "Safe restart".into(),
        ["restart", w] => format!("Restart {}", what(w)),
        ["stop", w] => format!("Stop {}", what(w)),
        ["status", _] => "Core status".into(),
        ["logs"] => "Core log".into(),
        ["secret-set"] => "Set the forging passphrase".into(),
        ["secret-clear"] => "Clear the forging passphrase".into(),
        ["update", "core"] => "Update Core".into(),
        ["update", "self"] => "Update core-control".into(),
        ["update", "check"] => "Check for updates".into(),
        ["tbw", x] => format!("core3-tbw: {x}"),
        _ => args.join(" "),
    }
}

/// Running or last finished jobs, from their logs.
async fn jobs(st: &State) -> Vec<IceJob> {
    let mut out = vec![];
    for e in std::fs::read_dir(&st.jobs_dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(user) = name.strip_suffix(".log") else { continue };
        let text = String::from_utf8_lossy(&std::fs::read(e.path()).unwrap_or_default()).to_string();
        let started = e.metadata().ok().and_then(|m| m.created().or(m.modified()).ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
        let running = unit_running(&job_unit(user)).await;
        if !running && let Ok(a) = account(user) {
            clear_secret(&a);
        }
        out.push(parse_job(user, "ark", &text, running, started));
    }
    out
}

fn clear_secret(a: &Account) {
    if let Some(dir) = secret_file(a).parent().filter(|d| d.exists()) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn open_log(st: &State, user: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(&st.jobs_dir)?;
    std::fs::set_permissions(&st.jobs_dir, std::fs::Permissions::from_mode(0o700))?;
    let log = job_log(st, user);
    let _ = std::fs::remove_file(&log);
    Ok(log)
}

/// A job's output, for a page to follow.
pub fn output_source(st: &'static State, user: &str) -> Option<joblog::Source> {
    let input = if st.mock {
        let user = user.to_string();
        joblog::Input::Text(Box::new(move || crate::mock_ark::job_text(st, &user)))
    } else {
        joblog::Input::File(job_log(st, user), job_unit(user))
    };
    Some(joblog::Source { input, title: TITLE_MARK, exit: EXIT_MARK })
}

pub async fn start_job(st: &'static State, sw: &'static software::State, user: &str, args: Vec<String>) -> Result<String> {
    check_args(&args)?;
    if args[0] == "gateway" {
        if st.mock {
            st.mock_ran.lock().unwrap().push(args.clone());
        }
        return gateway::run(sw, st.mock, &args[1]).await;
    }
    if st.mock {
        return crate::mock_ark::start_job(st, user, args);
    }
    let a = account(user)?;
    let unit = job_unit(&a.name);
    if unit_running(&unit).await {
        bail!("another job is still running for {}", a.name);
    }
    let mut extra = vec![];
    if args[0] == "tbw" {
        let dir = tbw_dir(&a).with_context(|| format!("core3-tbw isn't in ~/core3-tbw for {}", a.name))?;
        let (tn, pn) = app_names(&read_plain(&dir.join("core/apps.json")).unwrap_or_default());
        extra = vec![format!("SM_TBW_DIR={}", dir.display()), format!("SM_TBW_APPS={tn} {pn}")];
    } else if !tool_script(&a).is_file() {
        bail!("core-control isn't in ~/{TOOL_DIR} for {}", a.name);
    }
    let name = Some(conf_get(&project_conf(&a), "name")).filter(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !s.is_empty()).unwrap_or_else(|| "ark".into());
    extra.push(format!("SM_CORE={name}"));
    st.forget(&a.name);
    let log = open_log(st, &a.name)?;
    spawn_job(&a, &unit, &log, &args, &extra).await?;
    Ok(format!("{}…", title(&args)))
}

async fn spawn_job(a: &Account, unit: &str, log: &Path, args: &[String], extra_env: &[String]) -> Result<()> {
    let head = std::iter::once(title(args)).chain(args.iter().cloned()).collect::<Vec<_>>().join("\t");
    let mut cmd: Vec<String> = vec![
        format!("--unit={unit}"),
        "--collect".into(),
        "--quiet".into(),
        format!("--description=Server Manager: {} for {}", title(args), a.name),
        "--property=Type=exec".into(),
        format!("--uid={}", a.uid),
        format!("--gid={}", a.gid),
        format!("--working-directory={}", a.home.display()),
        format!("--property=StandardOutput=truncate:{}", log.display()),
        "--property=StandardError=inherit".into(),
    ];
    for e in env(a).into_iter().chain(extra_env.iter().cloned()) {
        cmd.push(format!("--setenv={e}"));
    }
    cmd.push("--".into());
    cmd.extend(joblog::wrap(&format!("{TITLE_MARK}{head}"), EXIT_MARK));
    cmd.extend(["/bin/bash".into(), "-c".into(), job_script(), "ark-job".into()]);
    cmd.extend(args.iter().cloned());
    let mut c = std::process::Command::new("/usr/bin/systemd-run");
    c.args(&cmd);
    let o = output(c, Duration::from_secs(20)).await?;
    if !o.status.success() {
        bail!("couldn't start the job: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(())
}

/// The job's shell, as the account: core-control from its folder; core3-tbw's two scripts
/// through pm2 by their names. core-control's "Already up-to-date." is a success.
fn job_script() -> String {
    format!(
        r#"{STEP_FN}
cc() {{ ( cd "$HOME/{TOOL_DIR}" && /bin/bash ./ccontrol.sh "$@" ); }}
job() {{
  case "$1" in
    update)
      step "ccontrol update $2"
      f=$(mktemp) || return
      ( cd "$HOME/{TOOL_DIR}" && "$SM_PTY" {ARG} -- /bin/bash ./ccontrol.sh update "$2" ) | tee "$f"; r=${{PIPESTATUS[0]}}
      grep -q "Already up-to-date" "$f" && r=0
      rm -f "$f"; return $r ;;
    logs)
      for p in relay forger; do
        step "The last 100 lines of pm2's $SM_CORE-$p log"
        tail -n 100 "$HOME/.pm2/logs/$SM_CORE-$p-out.log"
        if [ -s "$HOME/.pm2/logs/$SM_CORE-$p-error.log" ]; then
          step "The last 30 lines of its error log"; tail -n 30 "$HOME/.pm2/logs/$SM_CORE-$p-error.log"
        fi
      done ;;
    secret-set)
      step "ccontrol secret set - (the passphrase comes on stdin)"
      [ -r "$SM_SECRET" ] || {{ echo "the passphrase is gone: set it again"; return 1; }}
      cc secret set - < "$SM_SECRET"; r=$?
      rm -f "$SM_SECRET"
      [ $r = 0 ] && echo "The forger uses it once it restarts: restart the forger when it suits you."
      return $r ;;
    secret-clear) step "ccontrol secret clear"; cc secret clear ;;
    tbw)
      set -- $2 $SM_TBW_APPS
      case "$1" in
        start)
          step "pm2 start $2 $3"
          if pm2 describe "$2" >/dev/null 2>&1; then pm2 start "$2" "$3"; else ( cd "$SM_TBW_DIR/core" && pm2 start apps.json ); fi || return
          pm2 save ;;
        *)
          step "pm2 $1 $2 $3"
          pm2 "$1" "$2" "$3" || return
          pm2 save ;;
      esac ;;
    *) step "ccontrol $*"; cc "$@" ;;
  esac
}}
job "$@""#
    )
}

/// The words of a typed passphrase, single spaces, in a buffer wiped when dropped.
fn join_words(phrase: &str) -> zeroize::Zeroizing<String> {
    let mut out = zeroize::Zeroizing::new(String::with_capacity(phrase.len()));
    for w in phrase.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// Set the forging passphrase: core-control reads it on stdin from a file only the account
/// can read, in its own folder in /run (tmpfs), which the job deletes. Core isn't restarted.
pub async fn set_secret(st: &'static State, user: &str, phrase: &str) -> Result<String> {
    let words = join_words(phrase);
    let count = words.split(' ').filter(|w| !w.is_empty()).count();
    if ![12, 24].contains(&count) || !words.bytes().all(|b| b.is_ascii_alphabetic() || b == b' ') {
        bail!("the forging passphrase is 12 or 24 words of letters");
    }
    let args = vec!["secret-set".to_string()];
    if st.mock {
        return crate::mock_ark::start_job(st, user, args);
    }
    let a = account(user)?;
    if !tool_script(&a).is_file() {
        bail!("core-control isn't in ~/{TOOL_DIR} for {}", a.name);
    }
    let unit = job_unit(&a.name);
    if unit_running(&unit).await {
        bail!("another job is still running for {}", a.name);
    }
    let f = secret_file(&a);
    let dir = f.parent().context("no folder")?;
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    std::os::unix::fs::chown(dir, Some(a.uid), Some(a.gid))?;
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&f)?;
        file.write_all(zeroize::Zeroizing::new(format!("{}\n", words.as_str())).as_bytes())?;
        std::os::unix::fs::chown(&f, Some(a.uid), Some(a.gid))?;
    }
    st.forget(&a.name);
    let log = open_log(st, &a.name)?;
    if let Err(e) = spawn_job(&a, &unit, &log, &args, &[format!("SM_SECRET={}", f.display())]).await {
        clear_secret(&a);
        return Err(e);
    }
    Ok("Setting the forging passphrase…".into())
}

pub async fn cancel_job(st: &State, user: &str) -> Result<String> {
    if st.mock {
        st.mock_jobs.lock().unwrap().remove(user);
        return Ok("Stopped".into());
    }
    let unit = job_unit(user);
    if !unit_running(&unit).await {
        bail!("no job is running");
    }
    let mut c = std::process::Command::new("/usr/bin/systemctl");
    c.args(["stop", &unit]);
    let o = output(c, Duration::from_secs(60)).await?;
    if !o.status.success() {
        bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
    }
    if let Ok(a) = account(user) {
        clear_secret(&a);
    }
    Ok("Stopped the job".into())
}

pub async fn dismiss_job(st: &State, user: &str) -> Result<String> {
    if st.mock {
        st.mock_jobs.lock().unwrap().remove(user);
        return Ok("Dismissed".into());
    }
    if unit_running(&job_unit(user)).await {
        bail!("the job is still running");
    }
    let _ = std::fs::remove_file(job_log(st, user));
    Ok("Dismissed".into())
}

// ---------- logs ----------

const LOG_SOURCES: &[&str] = &["relay", "forger", "errors", "tbw", "pay", "ark-gateway"];

/// "2026-12-16 10:00 +01:00: text" (core3-tbw's pm2 log_date_format) -> unix ms and text;
/// Core's own "[2026-12-16 10:00:00.123] INFO : …" lines as on the Mainsail page.
pub fn log_line(l: &str) -> (Option<i64>, String) {
    let (t, m) = pm2_line(l);
    if t.is_some() {
        return (t, m);
    }
    let parse = || -> Option<(i64, &str)> {
        let (stamp, msg) = l.split_once(": ")?;
        let mut w = stamp.split(' ');
        let (date, hm, zone) = (w.next()?, w.next()?, w.next()?);
        if w.next().is_some() || date.len() != 10 || hm.len() != 5 {
            return None;
        }
        let (t, _) = pm2_line(&format!("[{date} {hm}:00.000] x"));
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let (zh, zm) = zone.trim_start_matches(['+', '-']).split_once(':')?;
        let off = sign * (zh.parse::<i64>().ok()? * 3600 + zm.parse::<i64>().ok()? * 60) * 1000;
        Some((t? - off, msg))
    };
    match parse() {
        Some((t, msg)) => (Some(t), msg.to_string()),
        None => (None, l.to_string()),
    }
}

/// Core's and core3-tbw's pm2 logs (read as root, by offset; a link is refused) and
/// ark-gateway's journal: the newest `lines` of each, or what came after `cursor`.
pub async fn logs(st: &State, user: &str, sources: &[String], cursor: &str, lines: u32) -> Result<(Vec<IceLogLine>, String)> {
    let sources: Vec<&str> = LOG_SOURCES.iter().copied().filter(|s| sources.is_empty() || sources.iter().any(|x| x == s)).collect();
    if st.mock {
        return Ok(crate::mock_ark::logs(&sources, cursor, lines));
    }
    let a = account(user)?;
    let lines = lines.clamp(1, 2000) as usize;
    let mut cur: HashMap<&str, (u64, u64)> = HashMap::new();
    let mut gw_cur = None;
    for part in cursor.split('|').filter(|p| !p.is_empty()) {
        if let Some(j) = part.strip_prefix("gw:") {
            if !cursor_ok(j) {
                bail!("bad cursor");
            }
            gw_cur = Some(j);
            continue;
        }
        let mut it = part.split(':');
        let (Some(k), Some(i), Some(o), None) = (it.next(), it.next(), it.next(), it.next()) else { bail!("bad cursor") };
        let k = ["r", "f", "e", "g", "t", "p"].into_iter().find(|x| *x == k).context("bad cursor")?;
        cur.insert(k, (i.parse().context("bad cursor")?, o.parse().context("bad cursor")?));
    }
    let name = Some(conf_get(&project_conf(&a), "name")).filter(|s| !s.is_empty()).unwrap_or_else(|| "ark".into());
    let (tn, pn) = tbw_dir(&a).map(|d| app_names(&read_plain(&d.join("core/apps.json")).unwrap_or_default())).unwrap_or_default();
    let files = [
        ("relay", "r", format!("{name}-relay-out.log")),
        ("forger", "f", format!("{name}-forger-out.log")),
        ("errors", "e", format!("{name}-relay-error.log")),
        ("errors", "g", format!("{name}-forger-error.log")),
        ("tbw", "t", format!("{tn}-out.log")),
        ("pay", "p", format!("{pn}-out.log")),
    ];
    let mut out = vec![];
    let mut next = vec![];
    for (src, key, file) in files {
        if !sources.contains(&src) || file.starts_with("-out") {
            continue;
        }
        let path = a.home.join(".pm2/logs").join(&file);
        let p = cur.get(key).copied();
        let (ls, (ino, off)) = tokio::task::spawn_blocking(move || read_tail(&path, p, lines)).await?;
        let mut last = 0;
        for l in ls {
            let (t, msg) = log_line(&l);
            last = t.unwrap_or(last);
            out.push(IceLogLine { t: last, role: src.into(), msg });
        }
        next.push(format!("{key}:{ino}:{off}"));
    }
    if sources.contains(&"ark-gateway") {
        let last = journal(&[format!("_SYSTEMD_UNIT={}", gateway::UNIT)], "ark-gateway", gw_cur, lines, &mut out).await?;
        if !last.is_empty() {
            next.push(format!("gw:{last}"));
        }
    }
    out.sort_by_key(|l| l.t);
    Ok((out, next.join("|")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_values_give_no_verdict() {
        let mut n = ArkNode { tool: true, pm2: true, relay: Some(MsProcess { status: "online".into(), ..Default::default() }), height: Some(100), net_height: Some(5100), peers_in: 3, validator_error: "no answer".into(), ..Default::default() };
        assert!(checks(&n, None, None)[0].text.contains("5000 blocks behind"));
        n.updating = vec!["sync".into(), "validator".into()];
        assert!(checks(&n, None, None).is_empty());
        // The network's consensus isn't part of the verdict, and a real problem still shows.
        n.updating = vec!["consensus".into()];
        n.net_height = n.height;
        n.validator_error.clear();
        assert_eq!(checks(&n, None, None)[0].level, "ok");
        // ark-gateway: its own words, and no verdict while its answer is old.
        let mut g = MsGateway { status: Some(proto::MsGatewayStatus { problems: vec!["the service is inactive".into()], ..Default::default() }), ..Default::default() };
        let c = checks(&n, None, Some(&g));
        assert_eq!((c[0].level.as_str(), c[0].text.as_str()), ("fail", "ark-gateway: the service is inactive"));
        g.updating = true;
        assert!(checks(&n, None, Some(&g)).is_empty());
        n.updating = vec!["sync".into()];
        n.relay.as_mut().unwrap().status = "stopped".into();
        assert_eq!(checks(&n, None, None)[0].level, "fail");
    }

    #[test]
    fn update_check() {
        let u = parse_updates("\ncore-control v4.2 hash: 22688ef status: current\n\nark-core v3.9.1 remote: v3.9.2 status: stale\n");
        assert_eq!((u.tool.installed.as_str(), u.tool.state.as_str()), ("4.2 (22688ef)", "current"));
        assert_eq!((u.core.installed.as_str(), u.core.available.as_str(), u.core.state.as_str()), ("3.9.1", "3.9.2", "update"));
        let u = parse_updates("core-control v4.2 hash: 22688ef status: stale\nark-core v3.9.1 hash: 1a2b3c4 status: current");
        assert_eq!((u.tool.state.as_str(), u.core.installed.as_str(), u.core.state.as_str()), ("update", "3.9.1 (1a2b3c4)", "current"));
        let u = parse_updates("ark-core v3.9.1 hash: 1a2b3c4 status: stale");
        assert_eq!(u.core.available, "newer commits");
    }

    #[test]
    fn args() {
        let a = |v: &[&str]| check_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>()).is_ok();
        assert!(a(&["restart", "forger"]) && a(&["restart", "safe"]) && a(&["gateway", "update"]) && !a(&["gateway", "run"]) && !a(&["restart", "safe", "dry"]) && a(&["stop", "all"]) && a(&["update", "core"]) && a(&["tbw", "restart"]) && a(&["logs"]));
        assert!(!a(&["restart"]) && !a(&["secret-set"]) && !a(&["update", "core", "x"]) && !a(&["tbw", "delete"]) && !a(&["database", "clear"]));
        assert_eq!(title(&["restart".into(), "forger".into()]), "Restart the forger");
    }

    #[test]
    fn key() {
        // ARK's documented test passphrase "this is a top secret passphrase".
        assert_eq!(public_key_hex("this is a top secret passphrase").unwrap(), "034151a3ec46b5670a682b0a63394f863587d1bc97483b1b6c70eb58e7f0aed192");
        assert!(name_ok("lighthouse") && name_ok("034151a3ec46b5670a682b0a63394f863587d1bc97483b1b6c70eb58e7f0aed192") && name_ok("AJWRd23HNEhPLkK1ymMnwnDBX2a7QBZqff"));
        assert!(!name_ok("Bad Name") && !name_ok("../x"));
    }

    #[test]
    fn config_ini() {
        let c = parse_config("[static]\natomic = 100000000\nnetwork = ark_mainnet\nstart_block = 0\n\n[delegate]\ndelegate = lighthouse\nmessage = thanks\nvoter_share = 90\nvoter_cap = 0\nvoter_min = 0\nwhitelist = N\nblacklist = Y\n\n[payment]\ninterval = 211\nmulti = Y\npassphrase = word word word\nsecondphrase = None\ndelegate_fee = 6,4\ndelegate_fee_address = AaaA,BbbB\n\n[donate]\ndonate = N\ndonate_percent = 0\n");
        assert_eq!((c.delegate.as_str(), c.voter_share.as_str(), c.interval, c.multi, c.blacklist, c.passphrase), ("lighthouse", "90", 211, true, true, true));
        assert_eq!(c.keep, vec![("6".to_string(), "AaaA".to_string()), ("4".to_string(), "BbbB".to_string())]);
        assert!(c.donate.is_none());
        assert!(!format!("{c:?}").contains("word"));
        assert!(!parse_config("[payment]\npassphrase = passphrase\n").passphrase);
    }

    #[test]
    fn apps() {
        let (t, p) = app_names("{\n  \"apps\": [{\n    \"name\": \"tbw\",\n\t\"version\": \"1.0.1\",\n    \"script\": \"tbw.py\",\n  },\n  {\n    \"name\": \"ark-pay\",\n    \"script\": \"pay.py\",\n  },]\n}");
        assert_eq!((t.as_str(), p.as_str()), ("tbw", "ark-pay"));
        assert_eq!(app_names(""), ("tbw".into(), "pay".into()));
    }

    #[test]
    fn consensus_tile() {
        let raw = ConsensusRaw { blocks: vec![(1003, 1040, "02aa".into()), (1002, 1024, "02bb".into()), (1001, 1016, "02aa".into())], round: 20, round_block: 34, round_size: 51, block_time: 8, validators: vec!["02aa".into()], error: String::new() };
        let c = consensus(&raw, "02aa");
        assert_eq!((c.blocks, c.first_try, c.missed, c.block_time_ms, c.produced, c.in_round), (3, 1, 1, 12000, 2, Some(true)));
        assert_eq!(consensus(&raw, "02cc").in_round, Some(false));
        assert_eq!(consensus(&raw, "").in_round, None);
    }

    #[test]
    fn delegate() {
        let v: Value = serde_json::from_str(r#"{"username":"lighthouse","address":"AJWRd23HNEhPLkK1ymMnwnDBX2a7QBZqff","publicKey":"02aa","votes":"215000000000000","rank":23,"isResigned":false,"blocks":{"produced":91234,"last":{"id":"x","height":38132800,"timestamp":{"epoch":1,"unix":1796900000,"human":"x"}}},"production":{"approval":1.6},"forged":{"fees":"1","rewards":"2","total":"3"}}"#).unwrap();
        let d = parse_validator(&v);
        assert_eq!((d.name.as_str(), d.rank, d.produced, d.last_block, d.last_block_at, d.forged.as_str()), ("lighthouse", Some(23), 91234, Some(38132800), Some(1_796_900_000_000), "3"));
    }

    #[test]
    fn lines() {
        let (t, m) = log_line("2026-12-16 10:00 +01:00: Last Block Height Retrieved:  38132800");
        assert_eq!(t, Some(1_797_411_600_000));
        assert_eq!(m, "Last Block Height Retrieved:  38132800");
        assert_eq!(log_line("Start Script").0, None);
        assert_eq!(log_line("[2026-12-11 05:01:51.942] INFO : Downloaded 1 block").0, Some(1_796_965_311_942));
    }

    #[test]
    fn db_output() {
        let v: Value = serde_json::from_str(r#"{"stored":3,"since_height":100,"last_height":300,"last_ts":307000000,"processed":2,"recent":[[300,307000000,"200000000","10000000",false]],"voters":4,"voters_unpaid":3,"unpaid":"1200000000","paid":"9000000000","top":[["AJWRd23HNEhPLkK1ymMnwnDBX2a7QBZqff","600000000","100",90.0]],"keep_unpaid":"5","keep_paid":"6","staged":0,"staged_total":"0","run_count":1,"tx_total":"77","runs":[[1796900000000,5,1,"77","7"]]}"#).unwrap();
        let s = parse_db(&v);
        assert_eq!((s.processed, s.last_at, s.recent[0].at, s.top[0].share, s.runs[0].kept.as_str()), (2, Some((307_000_000 + EPOCH) * 1000), (307_000_000 + EPOCH) * 1000, 90.0, "7"));
    }

    #[test]
    fn payouts() {
        // One run of two multipayments (64 + 2 payments) a minute apart, a manual transfer,
        // and an older run of one; the keep address is "K".
        let multi = |at: i64, pays: Vec<(&str, u64)>| json!({"type": 6, "typeGroup": 1, "timestamp": {"unix": at}, "asset": {"payments": pays.iter().map(|(a, x)| json!({"recipientId": a, "amount": x.to_string()})).collect::<Vec<_>>()}});
        let mut big: Vec<(&str, u64)> = vec![("A", 300); 63];
        big.push(("K", 1000));
        let now = 2_000_000_000;
        let txs = vec![
            multi(now, vec![("B", 50), ("C", 20)]),
            multi(now - 60, big),
            json!({"type": 0, "typeGroup": 1, "timestamp": {"unix": now - 100}, "recipient": "X", "amount": "999", "vendorField": "hello"}),
            json!({"type": 0, "typeGroup": 1, "timestamp": {"unix": now - 120}, "recipient": "B", "amount": "40", "vendorField": "thanks"}),
            multi(now - 86400, vec![("B", 45), ("K", 900)]),
        ];
        let p = paid_from(&txs, "thanks", &["K".into()], now - 30 * 86400);
        assert_eq!(p.run_count, 2);
        assert_eq!(p.runs[0].txs, 3);
        assert_eq!(p.runs[0].payments, 67);
        assert_eq!(p.runs[0].kept, "1000");
        assert_eq!(p.runs[0].total, (63 * 300 + 1000 + 50 + 20 + 40).to_string());
        assert_eq!(p.runs[0].at, now * 1000);
        assert_eq!(p.voters_last, 3);
        assert_eq!(p.kept, "1900");
        assert_eq!(p.to_voters, (63 * 300 + 50 + 20 + 40 + 45).to_string());
        let b = p.top.iter().find(|x| x.address == "B").unwrap();
        assert_eq!((b.last.as_str(), b.period.as_str()), ("90", "135"));
    }
}
