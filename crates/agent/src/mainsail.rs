//! Mainsail nodes run by core-control (a clone in ~/core-control, Mainsail in pm2 under
//! the account) and ark-tbw, the validator's reward sharing.
//!
//! Everything the node tools do runs as the account, never as root: core-control's commands
//! and ark-tbw's as jobs (systemd-run with the account's uid), with their output in a log the
//! page shows. Root only reads (pm2's list as the account, the local JSON-RPC, the public API,
//! the journal) and handles what a system ark-tbw service needs from root: its start, stop and
//! upgrade. The validator mnemonic goes to core-control on stdin, through a file only the
//! account can read, in /run (never on disk), and is never logged or sent back.

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use proto::{ArkTbwSettings, ArkTbwStatus, IceJob, IceLogLine, IceVersion, MsCheck, MsConsensus, MsGateway, MsNode, MsOverview, MsProcess, MsTbw, MsUpdates, MsValidator};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::joblog::{self, ARG};
use crate::iceroot::{Account, EXIT_MARK, STEP_FN, TITLE_MARK, amount_ok, candidates, dir_size, now, output, parse_job, parse_tbw_check, peers, read_plain, runuser, safe, space, strip_ansi, tbw_error, toml_get, toml_set, toml_str, unit_running, write_as};
use crate::gateway::{self, Chain};
use crate::software;

const TOOL_DIR: &str = "core-control";
const DATA: &str = ".config/mainsail/core";
const TBW_UNIT: &str = "ark-tbw.service";
const TBW_INSTALL: &str = "https://raw.githubusercontent.com/geopsllc/ark-tbw/mainsail/install.sh";
const TBW_REPO: &str = "geopsllc/ark-tbw";
const HEIGHT_EVERY: Duration = Duration::from_secs(3);
const NET_EVERY: Duration = Duration::from_secs(10);
const PM2_EVERY: Duration = Duration::from_secs(5);
const VALIDATOR_EVERY: Duration = Duration::from_secs(20);
const CONSENSUS_EVERY: Duration = Duration::from_secs(30);
/// The newest blocks the Consensus tile looks at.
const CONSENSUS_BLOCKS: u32 = 100;
const SIZE_EVERY: Duration = Duration::from_secs(600);
const UPDATES_EVERY: Duration = Duration::from_secs(1800);
const TBW_EVERY: Duration = Duration::from_secs(30);
/// Validators that produce blocks on Mainsail, until the network's config says (rc.10: 51).
const ACTIVE: u32 = 53;
const PEERLOG_EVERY: Duration = Duration::from_secs(60);
/// How much later than due a read may be before its last value counts as old.
const GRACE: Duration = Duration::from_secs(30);
/// How often the genesis height and round size are read again.
const GENESIS_EVERY: Duration = Duration::from_secs(3600);

/// The public API of a network, for its height and the validator.
fn public_api(network: &str) -> Option<&'static str> {
    match network {
        "testnet" => Some("https://testnet.mainsailhq.com/api"),
        _ => None,
    }
}

/// Preview: a job that "runs" for a while (started, unix start, args).
pub type MockJob = (Instant, i64, Vec<String>);

pub struct State {
    pub mock: bool,
    /// Results read in the background: key -> (when, value).
    cache: Mutex<HashMap<String, (Instant, Value)>>,
    busy: Mutex<HashSet<String>>,
    /// An ark-gateway job ran at the last look.
    pub gateway_busy: std::sync::atomic::AtomicBool,
    /// Job logs: <dir>/<user>.log.
    jobs_dir: PathBuf,
    /// Validator names set on the page, per account.
    names_file: PathBuf,
    /// Preview: jobs that "run" for a while (user -> started, unix start, args).
    pub mock_jobs: Mutex<HashMap<String, MockJob>>,
    pub mock_ran: Mutex<Vec<Vec<String>>>,
    pub mock_tbw: Mutex<ArkTbwSettings>,
    pub mock_names: Mutex<HashMap<String, String>>,
    /// Per account: validators.json's change time, whether it holds a mnemonic, and that
    /// mnemonic's public key (never the mnemonic).
    keys: Mutex<HashMap<String, (SystemTime, bool, String)>>,
}

impl State {
    pub fn new(mock: bool, state_dir: Option<&Path>) -> Self {
        let dir = state_dir.map(Path::to_path_buf).unwrap_or_else(|| std::env::temp_dir().join("server-manager-mock"));
        State {
            mock,
            cache: Default::default(),
            busy: Default::default(),
            gateway_busy: Default::default(),
            jobs_dir: dir.join("mainsail"),
            names_file: dir.join("mainsail-validators.json"),
            mock_jobs: Default::default(),
            mock_ran: Default::default(),
            mock_tbw: Mutex::new(crate::mock_mainsail::tbw_settings()),
            mock_names: Default::default(),
            keys: Default::default(),
        }
    }

    /// The last value of a background read, and a new read when it's due.
    pub(crate) fn bg<T, F>(&'static self, key: String, every: Duration, f: F) -> Option<T>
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
    pub(crate) fn old(&self, key: &str, every: Duration) -> bool {
        self.cache.lock().unwrap().get(key).is_none_or(|l| l.0.elapsed() > every + GRACE)
    }

    /// Read these again on the next look (after a job).
    fn forget(&self, user: &str) {
        let p = format!("{user}/");
        self.cache.lock().unwrap().retain(|k, _| !k.starts_with(&p));
    }
}

fn tool_script(a: &Account) -> PathBuf {
    a.home.join(TOOL_DIR).join("ccontrol.sh")
}
fn data_dir(a: &Account) -> PathBuf {
    a.home.join(DATA)
}

/// Accounts with a Mainsail node: core-control's clone for Mainsail, or Mainsail's config.
fn nodes_here() -> Vec<Account> {
    candidates()
        .into_iter()
        .filter(|a| {
            let conf = read_plain(&a.home.join(TOOL_DIR).join("project.conf")).unwrap_or_default();
            conf_get(&conf, "name") == "mainsail" || data_dir(a).join("crypto.json").is_file()
        })
        .collect()
}

/// A `key="value"` line of a shell config.
pub(crate) fn conf_get(text: &str, key: &str) -> String {
    text.lines().find_map(|l| l.trim().strip_prefix(key).and_then(|r| r.strip_prefix('='))).map(|v| v.trim().trim_matches(['"', '\'']).to_string()).unwrap_or_default()
}

/// The account's environment for core-control, pm2 and ark-tbw.
fn env(a: &Account) -> Vec<String> {
    let home = a.home.display().to_string();
    let run = format!("/run/user/{}", a.uid);
    vec![
        format!("HOME={home}"),
        format!("USER={}", a.name),
        format!("LOGNAME={}", a.name),
        "SHELL=/bin/bash".into(),
        format!("PNPM_HOME={home}/.pnpm"),
        format!("PATH={home}/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:{home}/.pnpm/bin:{home}/.pnpm"),
        "LANG=C.UTF-8".into(),
        format!("XDG_RUNTIME_DIR={run}"),
        format!("DBUS_SESSION_BUS_ADDRESS=unix:path={run}/bus"),
    ]
}

fn run_as(a: &Account, prog: &str, args: &[&str]) -> std::process::Command {
    let mut c = std::process::Command::new(runuser());
    c.args(["-u", &a.name, "--", "/usr/bin/env", "-i"]).args(env(a)).arg(prog).args(args).current_dir(&a.home).env_clear();
    c
}

// ---------- overview ----------

pub async fn overview(st: &'static State, sw: &'static software::State) -> MsOverview {
    let job = software::job(sw).filter(|j| j.title.contains("ark-tbw") || gateway::is_job(j) && (st.mock || gateway::here(Chain::Mainsail)));
    if st.mock {
        return crate::mock_mainsail::overview(st, job);
    }
    let running = |gw: bool| job.as_ref().is_some_and(|j| j.running && gateway::is_job(j) == gw);
    let sw_busy = running(false);
    let gw = gateway::read(st, Chain::Mainsail, running(true));
    let mut o = MsOverview { accounts: candidates().into_iter().map(|a| a.name).collect(), job, jobs: jobs(st).await, tbw: tbw_all(st, sw_busy).await, gateway: gw, ..Default::default() };
    let names = names(st);
    for a in nodes_here() {
        let tbw = o.tbw.iter().find(|t| t.user == a.name);
        // The page shows ark-gateway, one for the whole server, with the first node.
        let gw = o.gateway.as_ref().filter(|_| o.nodes.is_empty());
        let n = node(st, &a, tbw, gw, names.get(&a.name).cloned().unwrap_or_default()).await;
        o.nodes.push(n);
    }
    o
}

async fn node(st: &'static State, a: &Account, tbw: Option<&MsTbw>, gw: Option<&MsGateway>, page_name: String) -> MsNode {
    let conf = read_plain(&a.home.join(TOOL_DIR).join("project.conf")).unwrap_or_default();
    let crypto: Value = read_plain(&data_dir(a).join("crypto.json")).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    let port = |k: &str, d: u16| conf_get(&conf, k).parse().unwrap_or(d);
    // project.conf: p2p_port="4000", txpool_port="4007", evm_port="4008".
    let (p2p, txpool, evm) = (port("p2p_port", 4000), port("txpool_port", 4007), port("evm_port", 4008));
    let mut n = MsNode {
        user: a.name.clone(),
        network: crypto["network"]["name"].as_str().unwrap_or("testnet").to_string(),
        chain_id: crypto["network"]["chainId"].as_u64().unwrap_or(0),
        tool: tool_script(a).is_file(),
        tool_version: conf_get(&conf, "version"),
        tool_branch: git_branch(&a.home.join(TOOL_DIR)),
        p2p_port: p2p,
        txpool_port: txpool,
        ..Default::default()
    };
    (n.peers_in, n.peers_out) = peers(p2p);
    (n.disk_total, n.disk_free) = space(&a.home);
    let k = |s: &str| format!("{}/{s}", a.name);
    let out_log = a.home.join(".pm2/logs/mainsail-out.log");
    n.peer_shortage = st.bg(k("peerlog"), PEERLOG_EVERY, async move { tokio::task::spawn_blocking(move || peer_shortage(&read_tail(&out_log, None, 2000).0)).await.unwrap_or(0) }).filter(|_| !st.old(&k("peerlog"), PEERLOG_EVERY)).unwrap_or(0);

    let pid_alive = read_plain(&a.home.join(".pm2/pm2.pid")).and_then(|p| p.trim().parse::<u32>().ok()).is_some_and(|p| Path::new(&format!("/proc/{p}")).exists());
    n.pm2 = pid_alive;
    if pid_alive {
        let a2 = a.clone();
        match st.bg(k("pm2"), PM2_EVERY, async move { pm2_process(&a2).await }) {
            Some(p) => n.process = p,
            None => n.checking = true,
        }
        if st.old(&k("pm2"), PM2_EVERY) {
            n.updating.push("process".into());
        }
    }
    let h: Option<(Option<u64>, String)> = st.bg(k("height"), HEIGHT_EVERY, async move {
        match rpc_height(evm).await {
            Ok(h) => (Some(h), String::new()),
            Err(e) => (None, format!("{e:#}")),
        }
    });
    if let Some((h, e)) = h {
        (n.height, n.height_error) = (h, e);
    }
    (n.secret, n.node_key) = node_key(st, a);
    let data = a.home.join(".local/share/mainsail");
    n.data_size = st.bg(k("size"), SIZE_EVERY, async move { tokio::task::spawn_blocking(move || dir_size(&data)).await.unwrap_or(0) });

    let tbw_name = tbw.and_then(|t| t.config.as_ref()).map(|c| c.name.clone()).filter(|s| !s.is_empty());
    (n.validator_name, n.validator_source) = match (&tbw_name, page_name.is_empty()) {
        (Some(name), _) => (name.clone(), "ark-tbw".into()),
        (None, false) => (page_name, "page".into()),
        (None, true) => (String::new(), String::new()),
    };
    if let Some(api) = public_api(&n.network) {
        n.net_height = st.bg(format!("net/{}", n.network), NET_EVERY, async move { get(&format!("{api}/blockchain")).await.ok().and_then(|v| v["data"]["block"]["number"].as_u64()) }).flatten();
        if st.old(&k("height"), HEIGHT_EVERY) || st.old(&format!("net/{}", n.network), NET_EVERY) {
            n.updating.push("sync".into());
        }
        // The node's own key says which validator it produces for; a name is the fallback.
        let by_key = !n.node_key.is_empty();
        let id = if by_key { n.node_key.clone() } else { n.validator_name.clone() };
        if !id.is_empty() {
            let vkey = k(&format!("validator/{id}"));
            let r: Option<(Option<MsValidator>, String)> = st.bg(vkey.clone(), VALIDATOR_EVERY, async move {
                let r = if by_key { validator_by_key(api, &id).await } else { validator(api, &id).await.map(Some) };
                match r {
                    Ok(v) => (v, String::new()),
                    Err(e) => (None, format!("{e:#}")),
                }
            });
            if st.old(&vkey, VALIDATOR_EVERY) {
                n.updating.push("validator".into());
            }
            if let Some((v, e)) = r {
                if by_key {
                    n.validator_source = "node".into();
                    n.validator_name = v.as_ref().map(|v| if v.name.is_empty() { v.address.clone() } else { v.name.clone() }).unwrap_or_default();
                    if v.is_none() && e.is_empty() {
                        n.validator_error = "this node's key isn't registered to a validator: register its BLS key (with a proof of possession) to produce blocks".into();
                    }
                }
                if let (Some(v), Some(t)) = (&v, &tbw_name)
                    && !t.eq_ignore_ascii_case(&v.name)
                    && !t.eq_ignore_ascii_case(&v.address)
                {
                    n.tbw_mismatch = format!("ark-tbw pays for {t}, but this node produces blocks for {}", if v.name.is_empty() { &v.address } else { &v.name });
                }
                n.validator = v;
                if !e.is_empty() {
                    n.validator_error = e;
                }
            }
        }
    }
    if let Some(api) = public_api(&n.network) {
        let key = format!("consensus/{}", n.network);
        let gkey = format!("{key}/genesis");
        let genesis = st.cache.lock().unwrap().get(&gkey).filter(|v| v.0.elapsed() < GENESIS_EVERY).and_then(|v| serde_json::from_value::<(u64, u32)>(v.1.clone()).ok());
        let raw: Option<(Option<(u64, u32)>, ConsensusRaw)> = st.bg(key.clone(), CONSENSUS_EVERY, consensus_raw(api, genesis));
        if st.old(&key, CONSENSUS_EVERY) {
            n.updating.push("consensus".into());
        }
        if let Some((g, raw)) = raw {
            if let Some(g) = g
                && genesis != Some(g)
            {
                st.cache.lock().unwrap().insert(gkey, (Instant::now(), json!(g)));
            }
            if let (Some((_, size)), Some(v)) = (g, n.validator.as_mut()) {
                v.active = size;
            }
            n.consensus = Some(consensus(&raw, n.validator.as_ref().map_or("", |v| v.address.as_str())));
        }
    }
    if n.tool {
        n.updates = updates(st, a).await;
    }
    n.checks = checks(&n, tbw, gw);
    n
}

pub(crate) fn git_branch(dir: &Path) -> String {
    read_plain(&dir.join(".git/HEAD")).and_then(|h| h.trim().strip_prefix("ref: refs/heads/").map(str::to_string)).unwrap_or_default()
}

/// The `mainsail` process from `pm2 jlist`, as the account (only some fields are kept: the
/// list also carries the process environment).
async fn pm2_process(a: &Account) -> Option<MsProcess> {
    let o = output(run_as(a, "/bin/sh", &["-c", "exec pm2 jlist"]), Duration::from_secs(15)).await.ok()?;
    let text = String::from_utf8_lossy(&o.stdout);
    let start = text.find('[')?;
    let list: Vec<Value> = serde_json::from_str(&text[start..]).ok()?;
    let p = list.iter().find(|p| p["name"] == "mainsail")?;
    let e = &p["pm2_env"];
    Some(MsProcess {
        status: e["status"].as_str().unwrap_or("").to_string(),
        pid: p["pid"].as_u64().unwrap_or(0) as u32,
        since: e["pm_uptime"].as_i64().map(|ms| ms / 1000).unwrap_or(0),
        restarts: e["restart_time"].as_u64().unwrap_or(0) as u32,
        memory: p["monit"]["memory"].as_u64().unwrap_or(0),
        // pm2 gives a share of one core; the page shows it of all cores, as the IceRoot page does.
        cpu: (p["monit"]["cpu"].as_f64().unwrap_or(0.0) / std::thread::available_parallelism().map_or(1, |n| n.get()) as f64) as f32,
        version: e["version"].as_str().unwrap_or("").to_string(),
    })
}

pub(crate) async fn curl(args: &[&str], body: Option<&str>) -> Result<Value> {
    use tokio::io::AsyncWriteExt;
    let mut c = std::process::Command::new("/usr/bin/curl");
    c.args(["-sS", "--max-time", "5", "-A", "server-manager", "-w", "\n%{http_code}"]).args(args);
    let mut c = tokio::process::Command::from(c);
    c.kill_on_drop(true).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = c.spawn().context("running curl")?;
    if let (Some(mut i), Some(b)) = (child.stdin.take(), body) {
        i.write_all(b.as_bytes()).await?;
    }
    let o = tokio::time::timeout(Duration::from_secs(7), child.wait_with_output()).await.context("timed out")??;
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

/// The public API queues and limits requests since rc.10: a 429 is retried once.
async fn get(url: &str) -> Result<Value> {
    match curl(&[url], None).await {
        Err(e) if format!("{e:#}").contains("429") || format!("{e:#}").to_lowercase().contains("too many") => {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            curl(&[url], None).await
        }
        r => r,
    }
}

async fn rpc_height(port: u16) -> Result<u64> {
    let url = format!("http://127.0.0.1:{port}/api");
    let v = curl(&["-X", "POST", "-H", "Content-Type: application/json", "--data-binary", "@-", &url], Some(&json!({"jsonrpc": "2.0", "id": 1, "method": "eth_blockNumber", "params": []}).to_string()))
        .await
        .map_err(|e| anyhow::anyhow!("the node's JSON-RPC on port {port} doesn't answer: {e:#}"))?;
    let hex = v["result"].as_str().context("no block number in the answer")?;
    Ok(u64::from_str_radix(hex.trim_start_matches("0x"), 16)?)
}

async fn validator(api: &str, name: &str) -> Result<MsValidator> {
    let v = get(&format!("{api}/wallets/{name}")).await.map_err(|e| anyhow::anyhow!("{name}: {e:#}"))?;
    Ok(parse_validator(&v["data"]))
}

/// The wallet whose validator key this is, if any.
async fn validator_by_key(api: &str, key: &str) -> Result<Option<MsValidator>> {
    let v = get(&format!("{api}/wallets?attributes.validatorPublicKey={key}")).await?;
    Ok(v["data"].as_array().and_then(|d| d.first()).map(parse_validator))
}

/// validators.json, as far as this page reads it: the mnemonics, wiped from memory when
/// dropped (serde_json's own values would leave copies behind).
#[derive(serde::Deserialize)]
struct Validators {
    #[serde(default)]
    secrets: Vec<zeroize::Zeroizing<String>>,
}

/// Whether validators.json holds a mnemonic, and its BLS public key as the node derives it
/// (`deriveChild(deriveMaster(mnemonicToSeed(mnemonic)), 0)`, EIP-2333): the public key
/// finds the validator on chain. The file is read as root only when it changes; the
/// mnemonic is never logged, kept or sent anywhere, and every buffer holding it is wiped.
fn node_key(st: &State, a: &Account) -> (bool, String) {
    let path = data_dir(a).join("validators.json");
    let Some(mtime) = std::fs::symlink_metadata(&path).ok().filter(|m| m.file_type().is_file()).and_then(|m| m.modified().ok()) else {
        st.keys.lock().unwrap().remove(&a.name);
        return (false, String::new());
    };
    if let Some((t, has, k)) = st.keys.lock().unwrap().get(&a.name)
        && *t == mtime
    {
        return (*has, k.clone());
    }
    let text = zeroize::Zeroizing::new(read_plain(&path).unwrap_or_default());
    let v: Option<Validators> = serde_json::from_str(&text).ok();
    let first = v.as_ref().and_then(|v| v.secrets.iter().find(|s| !s.trim().is_empty()));
    let has = first.is_some();
    let key = first.and_then(|m| bls_public_hex(m)).unwrap_or_default();
    st.keys.lock().unwrap().insert(a.name.clone(), (mtime, has, key.clone()));
    (has, key)
}

/// The words of a typed phrase, lowercase, single spaces, in a buffer wiped when dropped.
fn join_words(phrase: &str) -> zeroize::Zeroizing<String> {
    let mut out = zeroize::Zeroizing::new(String::with_capacity(phrase.len()));
    for w in phrase.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(w.chars().flat_map(char::to_lowercase));
    }
    out
}

/// The BLS public key (hex) of a validator mnemonic; None if it isn't a valid BIP39 phrase.
/// Says nothing about the words on failure.
pub fn bls_public_hex(mnemonic: &str) -> Option<String> {
    let words = join_words(mnemonic);
    let m = bip39::Mnemonic::parse_in_normalized(bip39::Language::English, &words).ok()?;
    let seed = zeroize::Zeroizing::new(m.to_seed_normalized(""));
    let master = blst::min_pk::SecretKey::derive_master_eip2333(seed.as_ref()).ok()?;
    let pk = master.derive_child_eip2333(0).sk_to_pk().compress();
    Some(pk.iter().map(|b| format!("{b:02x}")).collect())
}

/// The network's last blocks and this round's validators, as the public API has them.
#[derive(Serialize, Deserialize, Default)]
struct ConsensusRaw {
    /// (number, header round, proposer, timestamp ms), newest first.
    blocks: Vec<(u64, u32, String, i64)>,
    round: u64,
    round_block: u32,
    #[serde(default)]
    round_size: u32,
    validators: Vec<String>,
    error: String,
}

/// The genesis height and the round size (roundValidators) of the network.
async fn genesis_round(api: &str) -> Option<(u64, u32)> {
    let g = get(&format!("{api}/blocks?limit=1&orderBy=number:asc")).await.ok()?["data"][0]["number"].as_u64()?;
    let size = get(&format!("{api}/node/configuration")).await.ok().and_then(|v| v["data"]["constants"]["roundValidators"].as_u64()).map_or(ACTIVE, |n| n as u32);
    Some((g, size))
}

async fn consensus_raw(api: &'static str, genesis: Option<(u64, u32)>) -> (Option<(u64, u32)>, ConsensusRaw) {
    let mut r = ConsensusRaw::default();
    // The first block after genesis starts round 1 (roundValidators blocks a round).
    let genesis = match genesis {
        Some(g) => Some(g),
        None => genesis_round(api).await,
    };
    match get(&format!("{api}/blocks?limit={CONSENSUS_BLOCKS}")).await {
        Ok(v) => {
            r.blocks = v["data"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|b| {
                            let ts = b["timestamp"].as_str().and_then(|t| t.parse().ok()).or_else(|| b["timestamp"].as_i64())?;
                            Some((b["number"].as_u64()?, b["round"].as_u64().unwrap_or(0) as u32, b["proposer"].as_str().unwrap_or("").to_lowercase(), ts))
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
        Err(e) => r.error = format!("{e:#}"),
    }
    if let (Some((g, size)), Some(&(h, ..))) = (genesis, r.blocks.first())
        && h > g
        && size > 0
    {
        r.round_size = size;
        let size = size as u64;
        r.round = (h - g - 1) / size + 1;
        r.round_block = ((h - g - 1) % size + 1) as u32;
        if let Ok(v) = get(&format!("{api}/rounds/{}/validators", r.round)).await {
            r.validators = v["data"].as_array().map(|a| a.iter().filter_map(|x| x["address"].as_str().map(str::to_lowercase)).collect()).unwrap_or_default();
        }
    }
    (genesis, r)
}

/// The Consensus tile from the raw blocks, for the validator at `address` ("" = none).
fn consensus(raw: &ConsensusRaw, address: &str) -> MsConsensus {
    let b = &raw.blocks;
    let address = address.to_lowercase();
    let mut c = MsConsensus { round: raw.round, round_block: raw.round_block, round_size: raw.round_size, blocks: b.len() as u32, error: raw.error.clone(), ..Default::default() };
    c.first_try = b.iter().filter(|x| x.1 == 0).count() as u32;
    c.missed = b.iter().map(|x| x.1).sum();
    if b.len() > 1 {
        c.block_time_ms = ((b[0].3 - b[b.len() - 1].3).max(0) / (b.len() as i64 - 1)) as u64;
    }
    if !address.is_empty() {
        c.produced = b.iter().filter(|x| x.2 == address).count() as u32;
        c.in_round = (!raw.validators.is_empty()).then(|| raw.validators.contains(&address));
    }
    c
}

pub fn parse_validator(d: &Value) -> MsValidator {
    let at = &d["attributes"];
    let s = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => "0".into(),
    };
    let is_validator = at["validatorPublicKey"].is_string();
    MsValidator {
        name: at["username"].as_str().unwrap_or("").to_string(),
        address: d["address"].as_str().unwrap_or("").to_string(),
        public_key: at["validatorPublicKey"].as_str().unwrap_or("").to_string(),
        rank: if is_validator { at["validatorRank"].as_u64().map(|r| r as u32) } else { None },
        resigned: at["validatorResigned"].as_bool().unwrap_or(false),
        votes: s(&at["validatorVoteBalance"]),
        balance: s(&d["balance"]),
        forged: s(&at["validatorForgedTotal"]),
        voters: at["validatorVotersCount"].as_u64().unwrap_or(0),
        produced: at["validatorProducedBlocks"].as_u64().unwrap_or(0),
        last_block: at["validatorLastBlock"]["number"].as_u64(),
        last_block_at: at["validatorLastBlock"]["timestamp"].as_i64(),
        active: ACTIVE,
    }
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

pub(crate) fn unit_running_sync(unit: &str) -> bool {
    std::process::Command::new("/usr/bin/systemctl").args(["is-active", "--quiet", unit]).status().is_ok_and(|s| s.success())
}

/// "core-control v5.1 hash: 2942a11 status: stale" and
/// "mainsail v0.0.1-rc.9 remote (rc): v0.0.1-rc.10 status: stale".
pub fn parse_updates(text: &str) -> MsUpdates {
    let mut u = MsUpdates::default();
    let state = |s: &str| if s == "stale" { "update" } else if s == "current" { "current" } else { "unknown" }.to_string();
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        let after = |k: &str| w.iter().position(|x| *x == k).and_then(|i| w.get(i + 1)).map(|s| s.to_string()).unwrap_or_default();
        match w.first().copied() {
            Some("core-control") => {
                let st = after("status:");
                u.tool = IceVersion { installed: format!("{} ({})", w.get(1).unwrap_or(&"").trim_start_matches('v'), after("hash:")), available: if st == "stale" { "newer commits".into() } else { String::new() }, state: state(&st), note: String::new() };
            }
            Some(_) if l.contains("remote (") => {
                let st = after("status:");
                let remote = w.iter().position(|x| x.ends_with("):")).and_then(|i| w.get(i + 1)).unwrap_or(&"").trim_start_matches('v').to_string();
                u.core = IceVersion { installed: w.get(1).unwrap_or(&"").trim_start_matches('v').to_string(), available: remote, state: state(&st), note: String::new() };
            }
            _ => {}
        }
    }
    u
}

/// What's wrong, worst first; one "ok" line when nothing is.
fn checks(n: &MsNode, tbw: Option<&MsTbw>, gw: Option<&MsGateway>) -> Vec<MsCheck> {
    let mut v = vec![];
    let mut add = |level: &str, text: String| v.push(MsCheck { level: level.into(), text });
    let old = |p: &str| n.updating.iter().any(|x| x == p);
    if !n.tool {
        add("warn", "core-control isn't in ~/core-control".into());
    }
    match &n.process {
        _ if n.checking || old("process") => {}
        _ if !n.pm2 => add("fail", "pm2 isn't running for this account".into()),
        None => add("fail", "Mainsail isn't in pm2's list".into()),
        Some(p) if p.status != "online" => add("fail", format!("Mainsail is {} in pm2", p.status)),
        _ => {}
    }
    if n.process.as_ref().is_some_and(|p| p.status == "online") && !old("process") {
        match (n.height, n.net_height) {
            _ if old("sync") => {}
            (None, _) => add("fail", n.height_error.clone()),
            (Some(h), Some(t)) if t > h + 20 => add("warn", format!("{} blocks behind the network", t - h)),
            _ => {}
        }
        // rc.10 peers check a peer's P2P port and ban inbound connections that don't last,
        // so a node whose port can't be reached from the internet ends up with no peers.
        let ports = format!("ports {} (P2P) and {} (transaction pool API)", n.p2p_port, n.txpool_port);
        if n.peers_in + n.peers_out == 0 {
            add("warn", format!("no peers: {ports} must be reachable from the internet (firewall, and the router behind NAT)"));
        } else if n.peers_in == 0 && n.process.as_ref().is_some_and(|p| p.since > 0 && now() - p.since > 900) {
            add("warn", format!("no inbound peers: {ports} may not be reachable from the internet"));
        }
        if n.peer_shortage >= 3 {
            add("warn", format!("Mainsail couldn't find enough peers {} times in 10 min: peers drop it when {ports} aren't reachable from the internet", n.peer_shortage));
        }
    }
    if old("validator") {
    } else if let Some(val) = &n.validator {
        let active = val.rank.is_some_and(|r| r <= val.active) && !val.resigned;
        if val.rank.is_none() {
            add("warn", format!("{} isn't a registered validator: register its BLS key (with a proof of possession) to produce blocks", n.validator_name));
        } else if val.resigned {
            add("warn", format!("{} has resigned", val.name));
        } else if active && !n.secret {
            add("fail", "active validator, but no mnemonic is set: it can't produce blocks".into());
        } else if let Some(at) = val.last_block_at.filter(|_| active)
            && now() - at / 1000 > 3600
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
        if t.service.is_empty() {
            add("warn", "ark-tbw has no service".into());
        } else if t.active != "active" {
            add("fail", format!("ark-tbw is {}", if t.active.is_empty() { "not running" } else { &t.active }));
        }
        if let Some(s) = t.status.as_ref().filter(|_| !t.updating) {
            if s.blocked > 0 {
                add("warn", format!("ark-tbw: {} recipient{} can't be paid (ark-tbw payees)", s.blocked, if s.blocked == 1 { "" } else { "s" }));
            }
            if s.paid.failed > 0 {
                add("warn", format!("ark-tbw: {} failed payment{}", s.paid.failed, if s.paid.failed == 1 { "" } else { "s" }));
            }
        }
        if !t.error.is_empty() && !t.updating {
            add("warn", format!("ark-tbw: {}", t.error));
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
        v.push(MsCheck { level: "ok".into(), text: "Mainsail is online and in sync".into() });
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

fn name_ok(n: &str) -> bool {
    let addr = n.len() == 42 && n.starts_with("0x") && n[2..].bytes().all(|b| b.is_ascii_hexdigit());
    addr || ((1..=20).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
}

pub fn set_name(st: &State, user: &str, name: &str) -> Result<String> {
    let name = name.trim();
    if !name.is_empty() && !name_ok(name) {
        bail!("a validator is a username (lowercase letters, digits, _) or a 0x address");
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
    Ok(if name.is_empty() { "Cleared".into() } else { format!("Showing {name}") })
}

// ---------- jobs ----------

pub fn account(user: &str) -> Result<Account> {
    candidates().into_iter().find(|a| a.name == user).with_context(|| format!("{user} isn't a regular account with a login shell"))
}

fn job_unit(user: &str) -> String {
    format!("sm-mainsail-{}", safe(user))
}
fn job_log(st: &State, user: &str) -> PathBuf {
    st.jobs_dir.join(format!("{}.log", safe(user)))
}
fn secret_file(a: &Account) -> PathBuf {
    PathBuf::from(format!("/run/sm-mainsail-{}/mnemonic", a.uid))
}

const TBW_ACTIONS: &[&str] = &["check", "pay-now", "status", "logs", "start", "stop", "restart", "reload", "upgrade", "payees"];

fn percent_ok(v: &str) -> bool {
    let (i, f) = v.split_once('.').unwrap_or((v, ""));
    (1..=3).contains(&i.len()) && f.len() <= 2 && i.bytes().chain(f.bytes()).all(|b| b.is_ascii_digit()) && v.parse::<f64>().is_ok_and(|p| (0.0..=100.0).contains(&p))
}
fn api_ok(u: &str) -> bool {
    (u.starts_with("http://") || u.starts_with("https://")) && u.len() <= 200 && u.bytes().all(|b| b.is_ascii_alphanumeric() || b".:/-_[]%".contains(&b))
}
fn address_ok(a: &str) -> bool {
    a.len() == 42 && a.starts_with("0x") && a[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn check_args(args: &[String]) -> Result<()> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let ok = match a.as_slice() {
        ["start" | "restart" | "stop" | "status" | "logs" | "secret-clear"] => true,
        ["restart", "safe"] | ["update", "core" | "self" | "check"] => true,
        ["tbw", x] => TBW_ACTIONS.contains(x),
        ["gateway", x] => gateway::action_ok(x),
        ["tbw-share", p] => percent_ok(p),
        ["tbw-install", name, api, share, keep] => name_ok(name) && (*api == "-" || api_ok(api)) && percent_ok(share) && (*keep == "-" || address_ok(keep)),
        _ => false,
    };
    if !ok {
        bail!("not a command this page runs: {}", args.join(" "));
    }
    Ok(())
}

pub fn title(args: &[String]) -> String {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["start"] => "Start Mainsail".into(),
        ["restart"] => "Restart Mainsail".into(),
        ["restart", "safe"] => "Safe restart".into(),
        ["stop"] => "Stop Mainsail".into(),
        ["status"] => "Mainsail status".into(),
        ["logs"] => "Mainsail log".into(),
        ["secret-set"] => "Set the validator mnemonic".into(),
        ["secret-clear"] => "Clear the validator mnemonic".into(),
        ["update", "core"] => "Update Mainsail".into(),
        ["update", "self"] => "Update core-control".into(),
        ["update", "check"] => "Check for updates".into(),
        ["tbw-install", ..] => "Install ark-tbw".into(),
        ["tbw-share", p] => format!("Voter share {p}%"),
        ["tbw", "logs"] => "ark-tbw log".into(),
        ["tbw", "pay-now"] => "ark-tbw: pay now".into(),
        ["tbw", x] => format!("ark-tbw {x}"),
        _ => args.join(" "),
    }
}

/// Where ark-tbw lives for an account: its config and binary.
fn tbw_install(a: &Account) -> Option<(PathBuf, PathBuf)> {
    let cfg = a.home.join(".ark-tbw/config.toml");
    if !cfg.is_file() {
        return None;
    }
    let bin = [a.home.join(".local/bin/ark-tbw"), PathBuf::from("/usr/local/bin/ark-tbw")].into_iter().find(|p| p.is_file())?;
    Some((cfg, bin))
}

/// "system" when /etc/systemd/system/ark-tbw.service runs as this account, "user" for a
/// rootless install, "" for none.
fn tbw_service(a: &Account) -> &'static str {
    let sys = std::fs::read_to_string(format!("/etc/systemd/system/{TBW_UNIT}")).unwrap_or_default();
    if sys.lines().any(|l| l.trim() == format!("User={}", a.name)) {
        return "system";
    }
    if a.home.join(".config/systemd/user").join(TBW_UNIT).is_file() {
        return "user";
    }
    ""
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
        out.push(parse_job(user, "mainsail", &text, running, started));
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

/// A job the agent ran itself (as root, for a system ark-tbw service): its log, finished.
fn done_job(st: &State, user: &str, args: &[String], step: &str, out: &str, code: i32) -> Result<String> {
    let log = open_log(st, user)?;
    let head = std::iter::once(title(args)).chain(args.iter().cloned()).collect::<Vec<_>>().join("\t");
    std::fs::write(&log, format!("{TITLE_MARK}{head}\n==> {step}\n{}\n{EXIT_MARK}{code}\n", strip_ansi(out).trim_end()))?;
    Ok(title(args))
}

/// A job's output, for a page to follow.
pub fn output_source(st: &'static State, user: &str) -> Option<joblog::Source> {
    let input = if st.mock {
        let user = user.to_string();
        joblog::Input::Text(Box::new(move || crate::mock_mainsail::job_text(st, &user)))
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
        if args == ["tbw", "upgrade"] {
            // A system service: the root software job, as on a server.
            st.mock_ran.lock().unwrap().push(args);
            let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            let cmds = vec![
                v(&["curl", "-fsSL", "-o", "/var/tmp/server-manager-ark-tbw/ark-tbw-x86_64-linux", "https://github.com/geopsllc/ark-tbw/releases/download/mainsail-v0.1.6/ark-tbw-x86_64-linux"]),
                v(&["sh", "-c", "cd /var/tmp/server-manager-ark-tbw && grep '  ark-tbw-x86_64-linux$' SHA256SUMS | sha256sum -c -"]),
                v(&["install", "-m", "755", "/var/tmp/server-manager-ark-tbw/ark-tbw-x86_64-linux", "/usr/local/bin/ark-tbw"]),
                v(&["systemctl", "try-restart", TBW_UNIT]),
            ];
            return software::start(sw, "Upgrade ark-tbw to mainsail-v0.1.6", cmds).await;
        }
        return crate::mock_mainsail::start_job(st, user, args);
    }
    let a = account(user)?;
    run_job(st, sw, &a, args).await
}

async fn run_job(st: &'static State, sw: &'static software::State, a: &Account, args: Vec<String>) -> Result<String> {
    let unit = job_unit(&a.name);
    if unit_running(&unit).await {
        bail!("another job is still running for {}", a.name);
    }
    let tbw = tbw_install(a);
    let kind = tbw_service(a);
    match args[0].as_str() {
        "tbw-install" if tbw.is_some() => bail!("ark-tbw is already installed for {}", a.name),
        "tbw-install" => {}
        "tbw" | "tbw-share" if tbw.is_none() => bail!("ark-tbw isn't installed for {}", a.name),
        "tbw" | "tbw-share" => {}
        _ if !tool_script(a).is_file() => bail!("core-control isn't in ~/{TOOL_DIR} for {}", a.name),
        _ => {}
    }
    // What a system service needs from root: done here, not by the account.
    if args[0] == "tbw" {
        let act = args[1].as_str();
        if act == "logs" {
            let mut c = std::process::Command::new("/usr/bin/journalctl");
            if kind == "user" {
                c.args([&format!("_SYSTEMD_USER_UNIT={TBW_UNIT}"), &format!("_UID={}", a.uid)]);
            } else {
                c.args(["-u", TBW_UNIT]);
            }
            c.args(["-n", "200", "--no-pager", "-o", "short-iso"]);
            let o = output(c, Duration::from_secs(20)).await?;
            st.forget(&a.name);
            return done_job(st, &a.name, &args, "journalctl -u ark-tbw -n 200", &String::from_utf8_lossy(&o.stdout), o.status.code().unwrap_or(1));
        }
        if kind == "system" && ["start", "stop", "restart", "reload"].contains(&act) {
            let mut c = std::process::Command::new("/usr/bin/systemctl");
            c.args([act, TBW_UNIT]);
            let o = output(c, Duration::from_secs(90)).await?;
            let mut text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            if o.status.success() {
                text.push_str(&format!("ark-tbw: {act} done"));
            }
            st.forget(&a.name);
            return done_job(st, &a.name, &args, &format!("systemctl {act} ark-tbw"), &text, o.status.code().unwrap_or(1));
        }
        if kind == "system" && act == "upgrade" {
            return tbw_upgrade_system(st, sw, a).await;
        }
    }
    st.forget(&a.name);
    let log = open_log(st, &a.name)?;
    spawn_job(a, &unit, &log, &args, &[]).await?;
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
    cmd.extend(["/bin/bash".into(), "-c".into(), job_script(), "mainsail-job".into()]);
    cmd.extend(args.iter().cloned());
    let mut c = std::process::Command::new("/usr/bin/systemd-run");
    c.args(&cmd);
    let o = output(c, Duration::from_secs(20)).await?;
    if !o.status.success() {
        bail!("couldn't start the job: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(())
}

/// The job's shell, as the account: core-control from its folder (it finds its files
/// there), ark-tbw with its config. core-control's "Already up-to-date." is a success.
fn job_script() -> String {
    format!(
        r#"{STEP_FN}
cc() {{ ( cd "$HOME/{TOOL_DIR}" && /bin/bash ./ccontrol.sh "$@" ); }}
tbw() {{
  t=""
  for p in "$HOME/.local/bin/ark-tbw" /usr/local/bin/ark-tbw; do [ -x "$p" ] && {{ t=$p; break; }}; done
  [ -n "$t" ] || {{ echo "ark-tbw isn't installed"; return 1; }}
  "$t" --config "$HOME/.ark-tbw/config.toml" "$@"
}}
job() {{
  case "$1" in
    update)
      case "$2" in
        core) step "ccontrol update core" ;;
        self) step "ccontrol update self" ;;
        *) step "ccontrol update check" ;;
      esac
      f=$(mktemp) || return
      ( cd "$HOME/{TOOL_DIR}" && "$SM_PTY" {ARG} -- /bin/bash ./ccontrol.sh update "$2" ) | tee "$f"; r=${{PIPESTATUS[0]}}
      grep -q "Already up-to-date" "$f" && r=0
      rm -f "$f"; return $r ;;
    logs)
      step "The last 200 lines of pm2's mainsail log"
      tail -n 200 "$HOME/.pm2/logs/mainsail-out.log"
      if [ -s "$HOME/.pm2/logs/mainsail-error.log" ]; then
        step "The last 50 lines of its error log"; tail -n 50 "$HOME/.pm2/logs/mainsail-error.log"
      fi ;;
    secret-set)
      step "ccontrol secret set - (the mnemonic comes on stdin)"
      [ -r "$SM_SECRET" ] || {{ echo "the mnemonic is gone: set it again"; return 1; }}
      cc secret set - < "$SM_SECRET"; r=$?
      rm -f "$SM_SECRET"; return $r ;;
    secret-clear) step "ccontrol secret clear"; cc secret clear ;;
    tbw-share) step "ark-tbw share set $2"; tbw share set "$2" && tbw share ;;
    tbw)
      step "ark-tbw $2"
      tbw "$2" ;;
    tbw-install)
      step "Installing ark-tbw from {TBW_INSTALL}"
      echo "    rootless (a user service, ~/.local/bin), in shadow mode: nothing is sent until payouts are enabled"
      f=$(mktemp) || return
      curl --proto =https --tlsv1.2 -fsSL -o "$f" {TBW_INSTALL} || {{ rm -f "$f"; return 1; }}
      api=$3; [ "$api" = - ] && api=""
      keep=$5; [ "$keep" = - ] && keep=""
      TBW_VALIDATOR="$2" TBW_API="$api" TBW_SHARE="$4" TBW_KEEP="$keep" /bin/bash "$f" --rootless -y; r=$?
      rm -f "$f"; return $r ;;
    *) step "ccontrol $*"; cc "$@" ;;
  esac
}}
job "$@""#
    )
}

/// Set the validator mnemonic: core-control reads it on stdin from a file only the account
/// can read, in its own folder in /run (tmpfs), which the job deletes.
pub async fn set_secret(st: &'static State, user: &str, phrase: &str) -> Result<String> {
    let words = join_words(phrase);
    let count = words.split(' ').filter(|w| !w.is_empty()).count();
    if ![12, 24].contains(&count) || !words.bytes().all(|b| b.is_ascii_lowercase() || b == b' ') {
        bail!("the validator mnemonic is 12 or 24 words of letters");
    }
    if bls_public_hex(&words).is_none() {
        bail!("that isn't a valid BIP39 mnemonic: check the words");
    }
    let args = vec!["secret-set".to_string()];
    if st.mock {
        return crate::mock_mainsail::start_job(st, user, args);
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
    Ok("Setting the validator mnemonic…".into())
}

/// Upgrade a system ark-tbw (its binary is root's): the release binary for this machine,
/// checked against the release's SHA256SUMS, then a restart.
async fn tbw_upgrade_system(st: &'static State, sw: &'static software::State, a: &Account) -> Result<String> {
    let tag = tbw_upd(st, a).map(|u| u.latest_tag).unwrap_or_default();
    if tag.is_empty() || !tag.starts_with("mainsail-v") || !tag.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b)) {
        bail!("no newer ark-tbw release found yet; check again in a minute");
    }
    let asset = format!("ark-tbw-{}-linux", std::env::consts::ARCH);
    let dir = "/var/tmp/server-manager-ark-tbw";
    let base = format!("https://github.com/{TBW_REPO}/releases/download/{tag}");
    let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let get = |file: &str| v(&["curl", "--proto", "=https", "--tlsv1.2", "-fsSL", "-o", &format!("{dir}/{file}"), &format!("{base}/{file}")]);
    let cmds = vec![
        v(&["rm", "-rf", dir]),
        v(&["mkdir", "-p", dir]),
        get(&asset),
        get("SHA256SUMS"),
        v(&["sh", "-c", &format!("cd {dir} && grep '  {asset}$' SHA256SUMS | sha256sum -c -")]),
        v(&["install", "-m", "755", &format!("{dir}/{asset}"), "/usr/local/bin/ark-tbw"]),
        v(&["systemctl", "try-restart", TBW_UNIT]),
        v(&["rm", "-rf", dir]),
    ];
    let r = software::start(sw, &format!("Upgrade ark-tbw to {tag}"), cmds).await;
    st.forget(&a.name);
    r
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

const LOG_SOURCES: &[&str] = &["mainsail", "errors", "ark-tbw", "ark-gateway"];
/// The most read from a file in one go.
const LOG_MAX: u64 = 1 << 20;

/// Mainsail's pm2 logs (read as root, by offset; a link is refused), ark-tbw's and ark-gateway's journal:
/// the newest `lines` of each, or what came after `cursor`.
pub async fn logs(st: &State, user: &str, sources: &[String], cursor: &str, lines: u32) -> Result<(Vec<IceLogLine>, String)> {
    let sources: Vec<&str> = LOG_SOURCES.iter().copied().filter(|s| sources.is_empty() || sources.iter().any(|x| x == s)).collect();
    if st.mock {
        return Ok(crate::mock_mainsail::logs(&sources, cursor, lines));
    }
    let a = account(user)?;
    let lines = lines.clamp(1, 2000) as usize;
    let mut cur: HashMap<&str, String> = HashMap::new();
    for part in cursor.split('|').filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once(':').context("bad cursor")?;
        if !cursor_ok(v) {
            bail!("bad cursor");
        }
        let k = ["o", "e", "j", "g"].into_iter().find(|x| *x == k).context("bad cursor")?;
        cur.insert(k, v.to_string());
    }
    let pos = |k: &str| cur.get(k).and_then(|v| v.split_once(':')).and_then(|(i, o)| Some((i.parse().ok()?, o.parse().ok()?)));
    let mut out = vec![];
    let mut next = vec![];
    for (src, key, file) in [("mainsail", "o", "mainsail-out.log"), ("errors", "e", "mainsail-error.log")] {
        if !sources.contains(&src) {
            continue;
        }
        let path = a.home.join(".pm2/logs").join(file);
        let (ls, (ino, off)) = tokio::task::spawn_blocking({
            let p = pos(key);
            move || read_tail(&path, p, lines)
        })
        .await?;
        let mut last = 0;
        for l in ls {
            let (t, msg) = pm2_line(&l);
            last = t.unwrap_or(last);
            out.push(IceLogLine { t: last, role: src.into(), msg });
        }
        next.push(format!("{key}:{ino}:{off}"));
    }
    for (src, key) in [("ark-tbw", "j"), ("ark-gateway", "g")] {
        if !sources.contains(&src) {
            continue;
        }
        let unit = if src == "ark-gateway" {
            vec![format!("_SYSTEMD_UNIT={}", gateway::UNIT)]
        } else if tbw_service(&a) == "user" {
            vec![format!("_SYSTEMD_USER_UNIT={TBW_UNIT}"), format!("_UID={}", a.uid)]
        } else {
            vec![format!("_SYSTEMD_UNIT={TBW_UNIT}")]
        };
        let last = journal(&unit, src, cur.get(key).map(String::as_str), lines, &mut out).await?;
        if !last.is_empty() {
            next.push(format!("{key}:{last}"));
        }
    }
    out.sort_by_key(|l| l.t);
    Ok((out, next.join("|")))
}

/// A journal cursor a page sent back: `journalctl --after-cursor` gets it as it is.
pub(crate) fn cursor_ok(v: &str) -> bool {
    v.len() <= 512 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"=;_-:".contains(&b))
}

/// The newest `lines` of a service's journal, or what came after `cursor`, into `out`; and
/// the new cursor ("" when there's nothing yet).
pub(crate) async fn journal(unit: &[String], role: &str, cursor: Option<&str>, lines: usize, out: &mut Vec<IceLogLine>) -> Result<String> {
    let mut c = std::process::Command::new("/usr/bin/journalctl");
    c.args(["--no-pager", "-o", "json", "-n", &lines.to_string()]);
    if let Some(j) = cursor {
        c.arg(format!("--after-cursor={j}"));
    }
    c.args(unit);
    let o = output(c, Duration::from_secs(15)).await?;
    let mut last = cursor.unwrap_or_default().to_string();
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
        let t = v["__REALTIME_TIMESTAMP"].as_str().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0) / 1000;
        out.push(IceLogLine { t, role: role.into(), msg: strip_ansi(&msg) });
    }
    Ok(last)
}

/// Complete lines after `pos` (inode, offset), or the file's last `lines` when there's no
/// position or the file was rotated; and the new position.
pub(crate) fn read_tail(path: &Path, pos: Option<(u64, u64)>, lines: usize) -> (Vec<String>, (u64, u64)) {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let none = (vec![], pos.unwrap_or((0, 0)));
    let Ok(mut f) = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) else { return none };
    let Ok(m) = f.metadata() else { return none };
    if !m.is_file() {
        return none;
    }
    let (ino, len) = (m.ino(), m.len());
    let follow = pos.filter(|(i, off)| *i == ino && *off <= len).map(|p| p.1);
    let start = follow.unwrap_or_else(|| len.saturating_sub(256 * 1024)).max(len.saturating_sub(LOG_MAX));
    let mut buf = vec![];
    if f.seek(SeekFrom::Start(start)).is_err() || f.take(LOG_MAX).read_to_end(&mut buf).is_err() {
        return none;
    }
    let end = buf.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
    let mut out: Vec<String> = String::from_utf8_lossy(&buf[..end]).lines().map(strip_ansi).collect();
    if follow.is_none() {
        if start > 0 && !out.is_empty() {
            out.remove(0);
        }
        let skip = out.len().saturating_sub(lines);
        out.drain(..skip);
    }
    (out, (ino, start + end as u64))
}

/// "[2026-12-11 05:01:51.942] INFO: …" -> its time (unix ms, UTC) and the rest.
/// "Couldn't find enough peers" lines within 10 minutes of the log's newest line (the log's
/// own clock, so the server's time zone doesn't matter).
fn peer_shortage(lines: &[String]) -> u32 {
    let parsed: Vec<(Option<i64>, String)> = lines.iter().map(|l| pm2_line(l)).collect();
    let Some(last) = parsed.iter().rev().find_map(|p| p.0) else { return 0 };
    let mut t = 0;
    parsed.iter().filter(|(at, msg)| { t = at.unwrap_or(t); last - t <= 600_000 && msg.contains("find enough peers") }).count() as u32
}

pub fn pm2_line(l: &str) -> (Option<i64>, String) {
    let parse = || -> Option<(i64, &str)> {
        let rest = l.strip_prefix('[')?;
        let (ts, msg) = rest.split_once("] ")?;
        let (date, time) = ts.split_once(' ')?;
        let d: Vec<i64> = date.split('-').map(|x| x.parse().ok()).collect::<Option<_>>()?;
        let (hms, ms) = time.split_once('.').unwrap_or((time, "0"));
        let t: Vec<i64> = hms.split(':').map(|x| x.parse().ok()).collect::<Option<_>>()?;
        if d.len() != 3 || t.len() != 3 {
            return None;
        }
        // Days from 1970-01-01 (Howard Hinnant's days_from_civil).
        let (y, m, dd) = (d[0] - i64::from(d[1] <= 2), d[1], d[2]);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + dd - 1;
        let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
        Some(((days * 86_400 + t[0] * 3600 + t[1] * 60 + t[2]) * 1000 + ms.parse::<i64>().ok()?, msg))
    };
    match parse() {
        Some((t, msg)) => (Some(t), msg.trim_start().to_string()),
        None => (None, l.to_string()),
    }
}

// ---------- ark-tbw ----------

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct TbwUpd {
    version: String,
    latest: String,
    latest_tag: String,
    update: bool,
    at: i64,
    error: String,
}

fn tbw_upd(st: &State, a: &Account) -> Option<TbwUpd> {
    st.cache.lock().unwrap().get(&format!("{}/tbw-update", a.name)).and_then(|c| serde_json::from_value(c.1.clone()).ok())
}

/// `sw_busy`: an ark-tbw upgrade is running as a software job (a system service).
async fn tbw_all(st: &'static State, sw_busy: bool) -> Vec<MsTbw> {
    let mut out = vec![];
    for a in candidates() {
        let Some((cfg, bin)) = tbw_install(&a) else { continue };
        let mut t = MsTbw { user: a.name.clone(), service: tbw_service(&a).into(), config: tbw_settings(&cfg), ..Default::default() };
        // Check again once a job has finished, and never while one runs: a check made during
        // an upgrade sees the old binary and would say "update" for the next half hour.
        let key = format!("{}/tbw-update", a.name);
        let busy = sw_busy || unit_running(&job_unit(&a.name)).await;
        let job_at = std::fs::metadata(job_log(st, &a.name)).and_then(|m| m.modified()).ok();
        let cached_at = st.cache.lock().unwrap().get(&key).map(|c| c.0);
        if let (Some(j), Some(at)) = (job_at, cached_at)
            && !busy
            && SystemTime::now().duration_since(j).is_ok_and(|d| d < at.elapsed())
        {
            st.cache.lock().unwrap().remove(&key);
        }
        let (a2, b2) = (a.clone(), bin.clone());
        let upd = if busy { tbw_upd(st, &a) } else { st.bg::<TbwUpd, _>(key, UPDATES_EVERY, async move {
            let c = run_as(&a2, &b2.display().to_string(), &["upgrade", "--check"]);
            match output(c, Duration::from_secs(60)).await {
                Ok(o) => {
                    let text = strip_ansi(&String::from_utf8_lossy(&o.stdout));
                    let p = parse_tbw_check(&text);
                    let tag = text.lines().find(|l| l.starts_with("latest")).and_then(|l| l.split_once('(')).map(|(_, r)| r.trim_end_matches(')').trim().to_string()).unwrap_or_default();
                    let mut u = TbwUpd { version: p.version, latest: p.latest, latest_tag: tag, update: p.update, at: now(), error: String::new() };
                    if !o.status.success() || u.latest.is_empty() {
                        u.error = tbw_error(&String::from_utf8_lossy(&o.stderr)).replace("root-tbw", "ark-tbw");
                    }
                    u
                }
                Err(e) => TbwUpd { at: now(), error: format!("{e:#}"), ..Default::default() },
            }
        }) };
        if let Some(u) = upd {
            (t.version, t.latest, t.latest_tag, t.update, t.update_at, t.update_error) = (u.version, u.latest, u.latest_tag, u.update, u.at, u.error);
        }
        if !t.service.is_empty() {
            let mut c = std::process::Command::new("/usr/bin/systemctl");
            if t.service == "user" {
                c.args(["--user", "-M", &format!("{}@", a.name)]);
            }
            c.args(["show", "-p", "ActiveState,ActiveEnterTimestamp,NRestarts", "--timestamp=unix", TBW_UNIT]);
            if let Ok(o) = output(c, Duration::from_secs(5)).await {
                let text = String::from_utf8_lossy(&o.stdout).to_string();
                let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix('='))).unwrap_or("").to_string();
                t.active = get("ActiveState");
                t.restarts = get("NRestarts").parse().unwrap_or(0);
                t.since = get("ActiveEnterTimestamp").trim_start_matches('@').parse().unwrap_or(0);
            }
        }
        let (a2, c2, b2) = (a.clone(), cfg.clone(), bin.clone());
        let r: Option<(i64, Option<ArkTbwStatus>, String)> = st.bg(format!("{}/tbw", a.name), TBW_EVERY, async move {
            let (s, e) = tbw_status(&a2, &c2, &b2).await;
            (now(), s, e)
        });
        t.updating = st.old(&format!("{}/tbw", a.name), TBW_EVERY);
        if let Some((at, s, e)) = r {
            (t.read_at, t.status, t.error) = (at, s, e);
        }
        if let (Some(c), Some(terms)) = (t.config.as_mut(), t.status.as_ref().and_then(|s| s.terms.as_ref())) {
            c.share = bp_percent(terms.share_bp);
            c.can_sweep = terms.sweep.is_some();
        }
        out.push(t);
    }
    out
}

fn cached_status(st: &State, user: &str) -> Option<ArkTbwStatus> {
    let v = st.cache.lock().unwrap().get(&format!("{user}/tbw")).map(|c| c.1.clone())?;
    serde_json::from_value::<(i64, Option<ArkTbwStatus>, String)>(v).ok()?.1
}

fn bp_percent(bp: u32) -> String {
    let s = format!("{}.{:02}", bp / 100, bp % 100);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

async fn tbw_status(a: &Account, cfg: &Path, bin: &Path) -> (Option<ArkTbwStatus>, String) {
    let cfg = cfg.display().to_string();
    let c = run_as(a, &bin.display().to_string(), &["--config", &cfg, "status", "--json"]);
    match output(c, Duration::from_secs(20)).await {
        Ok(o) if o.status.success() => match serde_json::from_slice::<ArkTbwStatus>(&o.stdout) {
            Ok(s) => (Some(s), String::new()),
            Err(e) => (None, format!("couldn't read ark-tbw's status: {e}")),
        },
        Ok(o) => {
            let e = String::from_utf8_lossy(&o.stderr);
            if e.contains("--json") && (e.contains("unexpected argument") || e.contains("unrecognized")) {
                return (None, "This ark-tbw is older than 0.1.5, which this page needs: update it".into());
            }
            (None, tbw_error(&e).replace("root-tbw", "ark-tbw"))
        }
        Err(e) => (None, format!("couldn't run ark-tbw: {e:#}")),
    }
}

/// The secret file ark-tbw reads: `secret_file` relative to the config's folder, inside it.
fn tbw_secret_path(cfg: &Path, text: &str) -> Result<PathBuf> {
    let name = toml_get(text, "payout", "secret_file").unwrap_or_else(|| "secret.toml".into());
    if name.is_empty() || name.starts_with('/') || name.split('/').any(|c| c == ".." || c.is_empty()) {
        bail!("payout.secret_file isn't a file in ~/.ark-tbw; set the passphrase on the server");
    }
    Ok(cfg.parent().unwrap_or(Path::new(".")).join(name))
}

fn tbw_settings(cfg: &Path) -> Option<ArkTbwSettings> {
    let text = read_plain(cfg)?;
    let g = |s: &str, k: &str| toml_get(&text, s, k).unwrap_or_default();
    let passphrase = tbw_secret_path(cfg, &text).ok().and_then(|p| read_plain(&p)).is_some_and(|t| toml_get(&format!("[s]\n{t}"), "s", "passphrase").is_some_and(|p| !p.trim().is_empty()));
    Some(ArkTbwSettings {
        api: g("network", "api"),
        name: g("validator", "name"),
        enabled: toml_get(&text, "payout", "enabled").is_none_or(|v| v == "true"),
        memo: g("payout", "memo"),
        keep_address: g("share", "keep_address"),
        every_blocks: toml_get(&text, "payout", "every_blocks").and_then(|v| v.parse().ok()).unwrap_or(0),
        min_amount: toml_get(&text, "payout", "min_amount").unwrap_or_else(|| "0".into()),
        max_fee: toml_get(&text, "payout", "max_fee").unwrap_or_else(|| "0.1".into()),
        share: g("share", "percent"),
        passphrase,
        sweep: toml_get(&text, "payout", "sweep").is_some_and(|v| v == "true"),
        include_self: toml_get(&text, "share", "include_self").is_some_and(|v| v == "true"),
        can_sweep: false,
    })
}

pub fn check_settings(s: &ArkTbwSettings) -> Result<()> {
    if !api_ok(&s.api) {
        bail!("the API must be an http(s) address");
    }
    if !name_ok(&s.name) {
        bail!("the validator is a username (lowercase letters, digits, _) or a 0x address");
    }
    if s.memo.len() > 255 || s.memo.chars().any(char::is_control) {
        bail!("the memo is one line of at most 255 bytes");
    }
    if !s.keep_address.is_empty() && !address_ok(&s.keep_address) {
        bail!("the keep address must be a 0x address, or empty");
    }
    if s.every_blocks > 100_000 {
        bail!("pay at most every 100,000 forged blocks");
    }
    if !amount_ok(&s.min_amount) || !amount_ok(&s.max_fee) {
        bail!("amounts are TARK, like 0 or 0.25");
    }
    if s.max_fee.trim_matches(|c| c == '0' || c == '.').is_empty() {
        bail!("the maximum fee must be above zero");
    }
    if !percent_ok(&s.share) {
        bail!("the voter share is a percentage from 0 to 100, at most 2 decimals");
    }
    if s.sweep && s.keep_address.is_empty() {
        bail!("sweeping needs a keep address to send to");
    }
    Ok(())
}

/// Save the settings (only their lines change), change the share from the next block on if
/// it differs, then `ark-tbw check` and a reload.
pub async fn set_settings(st: &'static State, user: &str, s: &ArkTbwSettings) -> Result<String> {
    check_settings(s)?;
    if st.mock {
        let mut m = st.mock_tbw.lock().unwrap();
        *m = ArkTbwSettings { passphrase: m.passphrase, ..s.clone() };
        return Ok("Saved and reloaded".into());
    }
    let a = account(user)?;
    let (cfg, bin) = tbw_install(&a).with_context(|| format!("ark-tbw isn't installed for {}", a.name))?;
    if s.every_blocks == 0 && toml_get(&read_plain(&cfg).unwrap_or_default(), "payout", "at").is_none_or(|v| v.trim() == "[]") {
        bail!("set how many forged blocks to pay after (payout.at times aren't set)");
    }
    let mut t = read_plain(&cfg).context("can't read ark-tbw's config")?;
    // Older ark-tbw refuses to start on keys it doesn't know: only write `sweep` to turn it on,
    // and only once the installed one has it.
    if s.sweep {
        let had = toml_get(&t, "payout", "sweep").is_some_and(|v| v == "true");
        if !had && !cached_status(st, &a.name).and_then(|s| s.terms).is_some_and(|t| t.sweep.is_some()) {
            bail!("this ark-tbw can't sweep yet: update it first");
        }
        if toml_get(&t, "share", "include_self").is_some_and(|v| v == "true") {
            bail!("sweeping can't go with share.include_self = true");
        }
    }
    t = toml_set(&t, "payout", "sweep", s.sweep.then_some("true"));
    t = toml_set(&t, "network", "api", Some(&toml_str(&s.api)));
    t = toml_set(&t, "validator", "name", Some(&toml_str(&s.name)));
    t = toml_set(&t, "payout", "enabled", Some(if s.enabled { "true" } else { "false" }));
    t = toml_set(&t, "payout", "memo", Some(&toml_str(&s.memo)));
    t = toml_set(&t, "share", "keep_address", (!s.keep_address.is_empty()).then(|| toml_str(&s.keep_address)).as_deref());
    t = toml_set(&t, "payout", "every_blocks", Some(&s.every_blocks.to_string()));
    t = toml_set(&t, "payout", "min_amount", Some(&s.min_amount));
    t = toml_set(&t, "payout", "max_fee", Some(&s.max_fee));
    let current = cached_status(st, &a.name).and_then(|s| s.terms).map(|t| bp_percent(t.share_bp));
    write_as(&a, &cfg, &t).await?;
    st.forget(&a.name);
    let (bin, cfgs) = (bin.display().to_string(), cfg.display().to_string());
    let tbw = |args: &[&str]| {
        let mut v = vec!["--config", &cfgs];
        v.extend_from_slice(args);
        run_as(&a, &bin, &v)
    };
    let mut msg = vec!["Saved".to_string()];
    if current.as_deref() != Some(s.share.as_str()) {
        let o = output(tbw(&["share", "set", &s.share]), Duration::from_secs(30)).await?;
        if !o.status.success() {
            bail!("saved, but the share wasn't changed: {}", tbw_error(&String::from_utf8_lossy(&o.stderr)).replace("root-tbw", "ark-tbw"));
        }
        msg.push(format!("voter share {}% from the next block", s.share));
    }
    let o = output(tbw(&["check"]), Duration::from_secs(60)).await?;
    if !o.status.success() {
        let out = strip_ansi(&format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)));
        bail!("saved, but ark-tbw check failed, so it wasn't reloaded: {}", out.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("").trim());
    }
    let active = match tbw_service(&a) {
        "system" => {
            let mut c = std::process::Command::new("/usr/bin/systemctl");
            c.args(["reload-or-restart", TBW_UNIT]);
            unit_running(TBW_UNIT).await && output(c, Duration::from_secs(60)).await.is_ok_and(|o| o.status.success())
        }
        "user" => output(tbw(&["reload"]), Duration::from_secs(60)).await.is_ok_and(|o| o.status.success()),
        _ => false,
    };
    msg.push(if active { "reloaded".into() } else { "applies when the service starts".into() });
    Ok(msg.join(" · "))
}

/// Write the validator wallet's passphrase into ark-tbw's secret file (as the account, 0600).
pub async fn set_phrase(st: &State, user: &str, phrase: &str) -> Result<String> {
    let words = join_words(phrase);
    let count = words.split(' ').filter(|w| !w.is_empty()).count();
    if ![12, 24].contains(&count) || !words.bytes().all(|b| b.is_ascii_lowercase() || b == b' ') {
        bail!("the wallet passphrase is 12 or 24 words of letters");
    }
    if st.mock {
        st.mock_tbw.lock().unwrap().passphrase = true;
        return Ok("Saved the passphrase".into());
    }
    let a = account(user)?;
    let (cfg, _) = tbw_install(&a).with_context(|| format!("ark-tbw isn't installed for {}", a.name))?;
    let text = read_plain(&cfg).context("can't read ark-tbw's config")?;
    let path = tbw_secret_path(&cfg, &text)?;
    let body = zeroize::Zeroizing::new(format!("# validator wallet passphrase (written by Server Manager)\npassphrase = {}\n", zeroize::Zeroizing::new(toml_str(&words)).as_str()));
    write_as(&a, &path, &body).await?;
    st.forget(&a.name);
    Ok("Saved the passphrase: run Check, then reload or restart ark-tbw".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_check() {
        let u = parse_updates("\ncore-control v5.1 hash: 2942a11 status: stale\n\nmainsail v0.0.1-rc.9 remote (rc): v0.0.1-rc.10 status: stale\n");
        assert_eq!(u.tool.installed, "5.1 (2942a11)");
        assert_eq!(u.tool.state, "update");
        assert_eq!((u.core.installed.as_str(), u.core.available.as_str(), u.core.state.as_str()), ("0.0.1-rc.9", "0.0.1-rc.10", "update"));
        let u = parse_updates("core-control v5.1 hash: 2942a11 status: current\nmainsail v0.0.1-rc.9 remote (rc): v0.0.1-rc.9 status: current");
        assert_eq!((u.tool.state.as_str(), u.core.state.as_str()), ("current", "current"));
    }

    #[test]
    fn args() {
        let a = |v: &[&str]| check_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>()).is_ok();
        assert!(a(&["restart"]) && a(&["restart", "safe"]) && !a(&["restart", "all"]) && a(&["update", "core"]) && a(&["tbw", "pay-now"]) && a(&["tbw-share", "55.5"]));
        assert!(a(&["tbw-install", "lighthouse", "https://testnet.mainsailhq.com/api", "50", "-"]));
        assert!(!a(&["secret-set"]) && !a(&["update", "core", "x"]) && !a(&["tbw", "cancel-payout"]) && !a(&["tbw-share", "101"]) && !a(&["tbw-share", "5.555"]));
        assert!(!a(&["tbw-install", "Bad Name", "-", "50", "-"]) && !a(&["tbw-install", "lighthouse", "-", "50", "0x12"]));
        assert_eq!(bp_percent(5000), "50");
        assert_eq!(bp_percent(8550), "85.5");
        assert_eq!(bp_percent(1), "0.01");
    }

    #[test]
    fn old_values_give_no_verdict() {
        let mut n = MsNode { tool: true, pm2: true, process: Some(MsProcess { status: "online".into(), ..Default::default() }), height: Some(100), net_height: Some(5100), peers_in: 3, validator_error: "no answer".into(), ..Default::default() };
        assert!(checks(&n, None, None)[0].text.contains("5000 blocks behind"));
        n.updating = vec!["sync".into(), "validator".into()];
        assert!(checks(&n, None, None).is_empty());
        // The network's consensus isn't part of the verdict, and a real problem still shows.
        n.updating = vec!["consensus".into()];
        n.net_height = n.height;
        n.validator_error.clear();
        assert_eq!(checks(&n, None, None)[0].level, "ok");
        // ark-gateway's own words: a warning while it serves, else a failure.
        let mut g = MsGateway { status: Some(proto::MsGatewayStatus { ok: true, problems: vec!["all streams are taken".into()], ..Default::default() }), ..Default::default() };
        assert_eq!((checks(&n, None, Some(&g))[0].level.as_str(), checks(&n, None, Some(&g))[0].text.as_str()), ("warn", "ark-gateway: all streams are taken"));
        g.status.as_mut().unwrap().ok = false;
        assert_eq!(checks(&n, None, Some(&g))[0].level, "fail");
        g.updating = true;
        assert!(checks(&n, None, Some(&g)).is_empty());
        n.updating = vec!["sync".into()];
        n.process.as_mut().unwrap().status = "stopped".into();
        assert_eq!(checks(&n, None, None)[0].level, "fail");
    }

    #[test]
    fn consensus_tile() {
        let raw = ConsensusRaw {
            blocks: vec![(1060, 0, "0xaa".into(), 30_000), (1059, 2, "0xbb".into(), 21_000), (1058, 0, "0xaa".into(), 12_000)],
            round: 20,
            round_block: 50,
            round_size: 51,
            validators: vec!["0xaa".into(), "0xbb".into()],
            error: String::new(),
        };
        let c = consensus(&raw, "0xAA");
        assert_eq!((c.blocks, c.first_try, c.missed, c.block_time_ms, c.produced, c.in_round), (3, 2, 2, 9000, 2, Some(true)));
        assert_eq!(consensus(&raw, "0xcc").in_round, Some(false));
        assert_eq!(consensus(&raw, "").round_size, 51);
        assert_eq!(consensus(&raw, "").in_round, None);
    }

    #[test]
    fn pm2_lines() {
        let (t, m) = pm2_line("[2026-12-11 05:01:51.942] INFO:   [P2P] has downloaded 1 block");
        assert_eq!(t, Some(1_796_965_311_942));
        assert_eq!(m, "INFO:   [P2P] has downloaded 1 block");
        assert_eq!(pm2_line("plain line"), (None, "plain line".to_string()));
        let l = |t: &str, m: &str| format!("[2026-12-15 {t}.000] {m}");
        let log = vec![l("10:00:00", "WARN: Couldn't find enough peers"), l("10:15:00", "WARN: Couldn't find enough peers"), "  continued".into(), l("10:16:00", "WARN: Couldn't find enough peers"), l("10:20:00", "INFO: ok")];
        assert_eq!(peer_shortage(&log), 2);
        let dir = std::env::temp_dir().join(format!("sm-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("out.log");
        std::fs::write(&f, "a\nb\nc\npartial").unwrap();
        let (l, p) = read_tail(&f, None, 2);
        assert_eq!(l, ["b", "c"]);
        std::fs::write(&f, "a\nb\nc\npartial line\nd\n").unwrap();
        let (l, _) = read_tail(&f, Some(p), 10);
        assert_eq!(l, ["partial line", "d"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bls_key() {
        // The node's public test identity (packages/crypto-wif/test/identities.ts, wallet1).
        let m = "goddess laugh coin share picture napkin sausage surprise busy soft sting nothing drastic stove drive magic border amount symbol child swing peace book brass";
        assert_eq!(bls_public_hex(m).unwrap(), "84b19d74a9bcb9d9e6c59b6114499820fba555884403120149a0041b892136141cbe08d929c5a4dfa18b881467da5d68");
        assert!(bls_public_hex("not a mnemonic").is_none());
    }

    #[test]
    fn wallet() {
        let v: Value = serde_json::from_str(r#"{"address":"0xabc","balance":"5","attributes":{"username":"val","validatorRank":49,"validatorPublicKey":"85eb","validatorVoteBalance":"3355","validatorVotersCount":3,"validatorProducedBlocks":1303,"validatorForgedTotal":"2606","validatorLastBlock":{"number":24823371,"timestamp":1796962572098},"validatorResigned":false}}"#).unwrap();
        let w = parse_validator(&v);
        assert_eq!((w.name.as_str(), w.rank, w.voters, w.last_block), ("val", Some(49), 3, Some(24823371)));
    }

    #[test]
    fn status_json() {
        // ark-tbw 0.1.5's sample, one entry per list.
        let s: ArkTbwStatus = serde_json::from_str(r#"{"version":"0.1.5","chain":"mainsail","symbol":"TARK","decimals":18,
 "validator":{"name":"val","address":"0x9f3C1a7E2b4D6c8A0e1F3b5D7c9E1a3B5d7F9e21","network":"testnet","chain_id":11812},
 "live":false,"running":false,"indexed":{"height":24823341,"at":1796962314106},
 "terms":{"share_bp":5000,"keep_bp":5000,"keep_address":null,"share_fees":false,"every_blocks":10,"at":[],"min_amount":"0"},
 "pending_terms":[],"next_payout":{"own_blocks":4,"blocks_left":6,"at":null},
 "last_payout":{"height":24822923,"at":1796962310000},"last_check":{"at":1796962315000,"changes":0},
 "settling":0,"in_flight":0,"voters":3,"blocked":0,
 "unpaid":{"voters":"3999999960000000000","keep":"4000000040000000000"},
 "blocks":{"count":34,"since_height":24820337,"recent":[{"height":24823321,"at":1796962110846,"reward":"2000000000000000000","fee":"0","share_bp":5000,"voters":2,"payout":"999999990000000000","kept":"1000000010000000000"}]},
 "periods":[{"status":"open","from_height":24822924,"to_height":24823341,"blocks":4,"expected":"3999999960000000000","paid":"0","voters":0,"start":1796959604019,"end":null,"mode":null,"payout_id":null}],
 "paid":{"count":0,"total":"0","fees":"0","failed":0,"pending":0},
 "payouts":[{"id":3,"at":1796962310000,"height":24822923,"mode":"shadow","status":"done","reason":"block count","voters":2,"total":"19999531630000000000","to_voters":"9999999900000000000","fees":"0"}]}"#).unwrap();
        assert_eq!(s.symbol, "TARK");
        assert_eq!(s.periods[0].status, "open");
        assert_eq!(s.periods[0].to_height, Some(24823341));
        assert_eq!(s.payouts[0].reason, "block count");
        assert_eq!(s.terms.unwrap().share_bp, 5000);
        let m: ArkTbwStatus = serde_json::from_str(crate::mock_mainsail::STATUS).unwrap();
        assert_eq!(m.voters, 3);
        // A real one, when given: SM_TBW_JSON=path cargo test status_json
        if let Ok(p) = std::env::var("SM_TBW_JSON") {
            let r: ArkTbwStatus = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
            assert!(!r.periods.is_empty() && r.terms.is_some());
        }
    }
}
