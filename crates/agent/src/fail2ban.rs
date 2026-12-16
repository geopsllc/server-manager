//! fail2ban: its state through `fail2ban-client` (fixed argv, validated jail names and
//! addresses), and Server Manager's own configuration: one jail file that loads last
//! (jail.d/zz-server-manager.local, so it wins over jail.local and the distro defaults)
//! and a filter for Server Manager's own logins. Nothing else in /etc/fail2ban is touched.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use proto::{Fail2ban, Jail, JailSettings, JailTemplate, SecEvent};
use tokio::process::Command;

use crate::software;

pub const JAIL_FILE: &str = "/etc/fail2ban/jail.d/zz-server-manager.local";
pub const FILTER_FILE: &str = "/etc/fail2ban/filter.d/server-manager.conf";
const CLIENT: &str = "/usr/bin/fail2ban-client";
pub const LOG: &str = "/var/log/fail2ban.log";

/// Matches the agent's login lines (see auth.rs). User names there are validated (or
/// "(invalid)"), so a crafted name can't add a second rhost= to the line.
pub const FILTER: &str = "# Written by Server Manager: its failed logins, as logged by server-manager-agent.\n\
[Definition]\n\
failregex = ^.*authentication failure; rhost=<HOST> user=\\S+$\n\
\x20           ^.*login rate limited; rhost=<HOST> user=\\S+$\n\
ignoreregex =\n";

const HEADER: &str = "# Managed by Server Manager (Security page). Changes made here may be overwritten;\n# put your own settings in jail.local or another file in jail.d instead.\n";

/// Jails Server Manager can set up, when this server has what they watch.
struct Template {
    name: &'static str,
    description: &'static str,
}

const TEMPLATES: &[Template] = &[
    Template { name: "sshd", description: "SSH logins" },
    Template { name: "server-manager", description: "Server Manager logins" },
    Template { name: "recidive", description: "Repeat offenders: a long ban for addresses other jails keep banning" },
    Template { name: "nginx-http-auth", description: "nginx password-protected pages" },
    Template { name: "nginx-botsearch", description: "nginx: scanners looking for admin pages and scripts" },
    Template { name: "apache-auth", description: "Apache password-protected pages" },
    Template { name: "apache-badbots", description: "Apache: known bad crawlers" },
];

pub fn description(name: &str) -> String {
    TEMPLATES.iter().find(|t| t.name == name).map(|t| t.description.to_string()).unwrap_or_default()
}

fn template_present(name: &str) -> bool {
    match name {
        "sshd" => Path::new("/usr/sbin/sshd").exists(),
        "server-manager" | "recidive" => true,
        n if n.starts_with("nginx") => Path::new("/var/log/nginx").is_dir(),
        n if n.starts_with("apache") => Path::new("/var/log/apache2").is_dir(),
        _ => false,
    }
}

/// "normal" misses bots that disconnect before failing a password ("Connection
/// closed by authenticating user root ... [preauth]"), so they never get banned
/// while the Security page lists every try. "aggressive" counts them too; a key
/// login that succeeds never matches.
const SSHD_MODE: &str = "aggressive";

/// Keys a template needs besides enabled/limits.
async fn template_keys(name: &str) -> Vec<(String, String)> {
    let kv = |k: &str, v: String| (k.to_string(), v);
    match name {
        // The journal is the one place sshd's lines always reach (no auth.log on a
        // minimal install). Ubuntu's OpenSSH logs per-connection lines as sshd-session.
        "sshd" => vec![
            kv("backend", "systemd".into()),
            kv("journalmatch", "_COMM=sshd + _COMM=sshd-session".into()),
            kv("port", sshd_ports().await.unwrap_or_else(|| "ssh".into())),
            kv("mode", SSHD_MODE.into()),
        ],
        "server-manager" => vec![
            kv("filter", "server-manager".into()),
            kv("backend", "systemd".into()),
            kv("journalmatch", "_SYSTEMD_UNIT=server-manager-agent.service".into()),
            kv("port", web_port().to_string()),
        ],
        "recidive" => vec![kv("logpath", LOG.into())],
        _ => vec![],
    }
}

/// The port(s) sshd listens on, from its effective config.
pub async fn sshd_ports() -> Option<String> {
    let cfg = crate::security::sshd_config().await?;
    let ports: Vec<&str> = cfg.iter().filter(|(k, _)| k == "port").map(|(_, v)| v.as_str()).collect();
    (!ports.is_empty()).then(|| ports.join(","))
}

pub fn web_port() -> u16 {
    std::fs::read_to_string("/etc/server-manager/web.env")
        .ok()
        .and_then(|s| s.lines().find_map(|l| l.trim().strip_prefix("SM_LISTEN=").map(str::to_string)))
        .and_then(|l| l.rsplit(':').next().and_then(|p| p.trim().parse().ok()))
        .unwrap_or(9443)
}

// ---------- fail2ban-client ----------

async fn client(args: &[&str]) -> Result<String> {
    let out = tokio::time::timeout(Duration::from_secs(20), Command::new(CLIENT).args(args).output()).await.context("fail2ban-client didn't answer in time")??;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("{}", if e.is_empty() { text } else { e });
    }
    Ok(text)
}

/// "Jail list:\tsshd, server-manager" → names.
fn parse_jail_list(s: &str) -> Vec<String> {
    s.lines()
        .find_map(|l| l.split_once("Jail list:").map(|(_, r)| r))
        .map(|r| r.split(',').map(|j| j.trim().to_string()).filter(|j| !j.is_empty()).collect())
        .unwrap_or_default()
}

/// `fail2ban-client status JAIL`: counters and the banned list.
fn parse_jail_status(name: &str, s: &str) -> Jail {
    let field = |key: &str| s.lines().find_map(|l| l.split_once(key).map(|(_, r)| r.trim().to_string())).unwrap_or_default();
    let num = |key: &str| field(key).parse().unwrap_or(0);
    Jail {
        name: name.into(),
        description: description(name),
        failed_now: num("Currently failed:"),
        failed_total: num("Total failed:"),
        banned_now: num("Currently banned:"),
        banned_total: num("Total banned:"),
        banned: field("Banned IP list:").split_whitespace().map(str::to_string).collect(),
        ..Default::default()
    }
}

/// The journal reader of python3-systemd, which fail2ban's systemd backend imports.
const PY_SYSTEMD: &str = "/usr/lib/python3/dist-packages/systemd/journal.py";

pub fn installed() -> bool {
    Path::new(CLIENT).exists()
}

pub async fn status(st: &'static State, sw: &'static software::State) -> Fail2ban {
    let job = software::job(sw).filter(|j| j.title.contains("fail2ban"));
    if let Some(m) = &st.mock {
        let m = m.lock().unwrap();
        let mut f = m.f2b.clone();
        f.networks = uncovered(vec!["fe80::/10".into(), "192.168.1.0/24".into(), "2001:db8:1::/64".into()], &f.ignore);
        f.available = TEMPLATES.iter().filter(|t| !t.name.starts_with("apache") && !t.name.starts_with("nginx") && !f.jails.iter().any(|j| j.name == t.name)).map(|t| JailTemplate { name: t.name.into(), description: t.description.into() }).collect();
        f.job = job;
        return f;
    }
    let mut f = Fail2ban { installed: installed(), job, ..Default::default() };
    if !f.installed {
        return f;
    }
    f.version = client(&["--version"]).await.ok().map(|v| v.trim_start_matches("Fail2Ban v").trim().to_string());
    let managed = read_config().map(|c| c.into_iter().map(|(n, _)| n).collect::<Vec<_>>()).unwrap_or_default();
    match client(&["status"]).await {
        Ok(s) => {
            f.running = true;
            for name in parse_jail_list(&s) {
                if !proto::validate::jail_name(&name) {
                    continue;
                }
                let Ok(js) = client(&["status", &name]).await else { continue };
                let mut j = parse_jail_status(&name, &js);
                let get = |k: &'static str| {
                    let name = name.clone();
                    async move { client(&["get", &name, k]).await.ok().and_then(|v| v.trim().parse::<i64>().ok()) }
                };
                j.maxretry = get("maxretry").await.unwrap_or(0) as u32;
                j.findtime = get("findtime").await.unwrap_or(0);
                j.bantime = get("bantime").await.unwrap_or(0);
                j.managed = managed.contains(&name);
                f.jails.push(j);
            }
            if let Some(j) = f.jails.first() {
                if let Ok(s) = client(&["get", &j.name, "ignoreip"]).await {
                    f.ignore = parse_ignore(&s);
                }
            }
        }
        Err(e) => {
            let active = Command::new("/usr/bin/systemctl").args(["is-active", "fail2ban"]).output().await.map(|o| o.status.success()).unwrap_or(false);
            if active {
                f.error = Some(format!("fail2ban is running but didn't answer: {e:#}"));
            }
        }
    }
    f.available = TEMPLATES
        .iter()
        .filter(|t| template_present(t.name) && !f.jails.iter().any(|j| j.name == t.name))
        .map(|t| JailTemplate { name: t.name.into(), description: t.description.into() })
        .collect();
    f.history = history(LOG, 300);
    f.networks = uncovered(local_networks().await, &f.ignore);
    f
}

/// `get JAIL ignoreip` prints a list ("These IP addresses/networks are ignored:" then
/// "|- 127.0.0.1/8" lines), or the addresses on one line in older versions.
fn parse_ignore(s: &str) -> Vec<String> {
    let mut out = vec![];
    for l in s.lines() {
        let l = l.trim().trim_start_matches(['|', '`', '-', ' ']);
        if l.contains("ignored") || l.contains("No IP") {
            continue;
        }
        for w in l.split_whitespace() {
            if proto::validate::ip_or_cidr(w) && !out.iter().any(|x| x == w) {
                out.push(w.to_string());
            }
        }
    }
    out
}

/// Ban and unban lines from fail2ban's own log, newest first.
pub fn history(path: &str, cap: usize) -> Vec<SecEvent> {
    let off = crate::security::local_offset();
    let mut out = vec![];
    for file in [format!("{path}.1"), path.to_string()] {
        let Ok(text) = crate::security::read_tail(Path::new(&file), 4 << 20) else { continue };
        for l in text.lines() {
            if let Some(e) = parse_history_line(l, off) {
                out.push(e);
            }
        }
    }
    out.reverse();
    out.truncate(cap);
    out
}

/// "2026-12-03 10:00:00,123 fail2ban.actions [1234]: NOTICE  [sshd] Ban 1.2.3.4"
fn parse_history_line(l: &str, offset: i64) -> Option<SecEvent> {
    if !l.contains("fail2ban.actions") {
        return None;
    }
    let (date, rest) = l.split_at_checked(19)?;
    let t = crate::security::parse_ymd_hms(date)? - offset;
    let (_, after) = rest.split_once("]: ")?;
    let jail_start = after.find('[')?;
    let jail_end = after[jail_start..].find(']')? + jail_start;
    let jail = &after[jail_start + 1..jail_end];
    let mut words = after[jail_end + 1..].split_whitespace();
    let (kind, ip) = match (words.next()?, words.next()?) {
        ("Ban", ip) => ("ban", ip),
        ("Unban", ip) => ("unban", ip),
        ("Restore", "Ban") => ("ban", words.next()?),
        _ => return None,
    };
    proto::validate::ip(ip).then(|| SecEvent { t, source: "fail2ban".into(), kind: kind.into(), ip: Some(ip.into()), user: None, detail: jail.into(), failures: 0 })
}

// ---------- Server Manager's jail file ----------

type Config = Vec<(String, Vec<(String, String)>)>;

fn parse_config(s: &str) -> Config {
    let mut out: Config = vec![];
    for l in s.lines() {
        let l = l.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with(';') {
            continue;
        }
        if let Some(name) = l.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            out.push((name.trim().to_string(), vec![]));
        } else if let (Some((k, v)), Some(sec)) = (l.split_once('='), out.last_mut()) {
            sec.1.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

fn render_config(c: &Config) -> String {
    let mut s = HEADER.to_string();
    for (name, keys) in c {
        s += &format!("\n[{name}]\n");
        for (k, v) in keys {
            s += &format!("{k} = {v}\n");
        }
    }
    s
}

fn read_config() -> Option<Config> {
    std::fs::read_to_string(JAIL_FILE).ok().map(|s| parse_config(&s))
}

fn set(keys: &mut Vec<(String, String)>, k: &str, v: String) {
    match keys.iter_mut().find(|(x, _)| x == k) {
        Some(e) => e.1 = v,
        None => keys.push((k.to_string(), v)),
    }
}

fn section<'a>(c: &'a mut Config, name: &str) -> &'a mut Vec<(String, String)> {
    if let Some(i) = c.iter().position(|(n, _)| n == name) {
        return &mut c[i].1;
    }
    // [DEFAULT] goes first, jails after it.
    if name == "DEFAULT" {
        c.insert(0, (name.into(), vec![]));
        &mut c[0].1
    } else {
        c.push((name.into(), vec![]));
        &mut c.last_mut().unwrap().1
    }
}

fn check_settings(j: &JailSettings) -> Result<()> {
    if !proto::validate::jail_name(&j.name) || j.name.eq_ignore_ascii_case("default") || j.name.eq_ignore_ascii_case("includes") {
        bail!("invalid jail name");
    }
    if !(1..=100).contains(&j.maxretry) {
        bail!("attempts must be 1–100");
    }
    if !(60..=30 * 86400).contains(&j.findtime) {
        bail!("the time window must be between 1 minute and 30 days");
    }
    if j.bantime != -1 && !(60..=365 * 86400).contains(&j.bantime) {
        bail!("the ban must last between 1 minute and a year, or forever");
    }
    Ok(())
}

/// Default jails for a new install: SSH (if present), Server Manager and repeat offenders.
async fn default_config(ignore: Option<Vec<String>>) -> Config {
    let mut c: Config = vec![];
    if let Some(ips) = ignore {
        section(&mut c, "DEFAULT").push(("ignoreip".into(), ips.join(" ")));
    }
    for (name, retry, find, ban) in [("sshd", 5, 600, 3600), ("server-manager", 5, 600, 3600), ("recidive", 5, 86400, 7 * 86400)] {
        if !template_present(name) {
            continue;
        }
        let keys = section(&mut c, name);
        keys.push(("enabled".into(), "true".into()));
        keys.extend(template_keys(name).await);
        keys.push(("maxretry".into(), retry.to_string()));
        keys.push(("findtime".into(), find.to_string()));
        keys.push(("bantime".into(), ban.to_string()));
    }
    c
}

/// A network ("10.0.0.0/24", "::1", "127.0.0.1/8") as its address with host bits cleared
/// and its prefix length; a bare address is a /32 or /128.
fn net(s: &str) -> Option<(std::net::IpAddr, u8)> {
    use std::net::IpAddr;
    let (a, len) = match s.split_once('/') {
        Some((a, l)) => (a.parse::<IpAddr>().ok()?, l.parse::<u8>().ok()?),
        None => {
            let a = s.parse::<IpAddr>().ok()?;
            (a, if a.is_ipv4() { 32 } else { 128 })
        }
    };
    Some(match a {
        IpAddr::V4(v) if len <= 32 => (IpAddr::V4((u32::from(v) & if len == 0 { 0 } else { u32::MAX << (32 - len) }).into()), len),
        IpAddr::V6(v) if len <= 128 => (IpAddr::V6((u128::from(v) & if len == 0 { 0 } else { u128::MAX << (128 - len) }).into()), len),
        _ => return None,
    })
}

/// Canonical text for a network: "127.0.0.0/8", and bare addresses for single hosts.
fn net_str((a, len): (std::net::IpAddr, u8)) -> String {
    if (a.is_ipv4() && len == 32) || (a.is_ipv6() && len == 128) { a.to_string() } else { format!("{a}/{len}") }
}

/// Whether network `outer` contains all of `inner` (both as fail2ban-style text).
fn covers(outer: &str, inner: &str) -> bool {
    let (Some((oa, ol)), Some((ia, il))) = (net(outer), net(inner)) else { return false };
    oa.is_ipv4() == ia.is_ipv4() && ol <= il && net(&format!("{ia}/{ol}")).is_some_and(|(m, _)| m == oa)
}

/// Whether a network belongs on the never-ban list: private IPv4 networks; any IPv6
/// network except link-local (covered by fe80::/10), multicast and loopback; never a
/// single host (that's only the server's own address, not the network it's on).
fn attached(a: std::net::IpAddr, len: u8) -> bool {
    match a {
        std::net::IpAddr::V4(v) => v.is_private() && len < 32,
        std::net::IpAddr::V6(v) => !v.is_loopback() && !v.is_multicast() && !v.is_unspecified() && (v.segments()[0] & 0xffc0) != 0xfe80 && len < 128 && len >= 16,
    }
}

/// IPv6 link-local and the networks this server is on (from its addresses and its on-link
/// routes, so a DHCPv6 /128 still finds its /64), so a mistyped password on the LAN never
/// locks you out. Loopback isn't listed: fail2ban's `ignoreself` (on by default) already
/// skips every address of this server, loopback included.
async fn local_networks() -> Vec<String> {
    // Link-local: only reachable from the same segment, and needed for neighbour
    // discovery and `ssh fe80::…%iface`.
    let mut out: Vec<String> = vec!["fe80::/10".into()];
    let mut add = |n: (std::net::IpAddr, u8)| {
        let n = (attached(n.0, n.1)).then(|| net_str(n));
        if let Some(n) = n.filter(|n| !out.iter().any(|o| covers(o, n))) {
            out.push(n);
        }
    };
    let json = |args: &'static [&'static str]| async move {
        let o = Command::new("ip").args(args).output().await.ok()?;
        serde_json::from_slice::<serde_json::Value>(&o.stdout).ok()
    };
    if let Some(v) = json(&["-j", "addr"]).await {
        for a in v.as_array().into_iter().flatten().flat_map(|i| i["addr_info"].as_array().cloned().unwrap_or_default()) {
            if let (Some(ip), Some(len)) = (a["local"].as_str(), a["prefixlen"].as_u64()) {
                if let Some(n) = net(&format!("{ip}/{len}")) {
                    add(n);
                }
            }
        }
    }
    for args in [&["-j", "-4", "route", "show"][..], &["-j", "-6", "route", "show"][..]] {
        let Some(v) = json(args).await else { continue };
        // On-link routes only: a network behind a gateway isn't one this server is on.
        for r in v.as_array().into_iter().flatten().filter(|r| r.get("gateway").is_none()) {
            if let Some(n) = r["dst"].as_str().filter(|d| d.contains('/')).and_then(net) {
                add(n);
            }
        }
    }
    out
}

/// This server's networks that `ignore` doesn't cover yet.
fn uncovered(networks: Vec<String>, ignore: &[String]) -> Vec<String> {
    networks.into_iter().filter(|n| !ignore.iter().any(|i| covers(i, n))).collect()
}

/// Drop loopback entries (127.0.0.0/8, 127.0.0.1, ::1…): `ignoreself` covers them.
fn tidy_loopback(list: Vec<String>) -> Vec<String> {
    list.into_iter().filter(|x| !(covers("127.0.0.0/8", x) || covers("::1", x))).collect()
}

/// True when jail.local sets its own ignoreip (ours then leaves it alone).
fn own_ignore() -> bool {
    std::fs::read_to_string("/etc/fail2ban/jail.local").map(|s| s.lines().any(|l| l.trim_start().starts_with("ignoreip"))).unwrap_or(false)
}

/// Give the config a never-ban list (loopback and this server's private networks) when
/// it has none, so fail2ban can't lock the LAN out. Returns whether it changed.
async fn ensure_ignore(c: &mut Config) -> bool {
    if own_ignore() {
        return false;
    }
    let existing = c.iter_mut().find(|(n, _)| n == "DEFAULT").and_then(|(_, keys)| keys.iter_mut().find(|(k, _)| k == "ignoreip"));
    if let Some((_, v)) = existing {
        let old: Vec<String> = v.split_whitespace().map(str::to_string).collect();
        let new = tidy_loopback(old.clone());
        if new == old {
            return false;
        }
        *v = new.join(" ");
        return true;
    }
    let nets = local_networks().await;
    section(c, "DEFAULT").push(("ignoreip".into(), nets.join(" ")));
    true
}

/// Write the jail file, check the whole configuration and reload; on any failure the
/// previous file comes back.
async fn apply(c: &Config) -> Result<()> {
    let old = std::fs::read_to_string(JAIL_FILE).ok();
    write_atomic(JAIL_FILE, &render_config(c))?;
    let result = async {
        client(&["--test"]).await.context("fail2ban rejected the configuration")?;
        client(&["reload"]).await.context("fail2ban couldn't reload")?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(e) = result {
        match old {
            Some(o) => write_atomic(JAIL_FILE, &o)?,
            None => std::fs::remove_file(JAIL_FILE)?,
        }
        let _ = client(&["reload"]).await;
        return Err(e);
    }
    Ok(())
}

fn write_atomic(path: &str, text: &str) -> Result<()> {
    let p = Path::new(path);
    std::fs::create_dir_all(p.parent().context("bad path")?)?;
    let tmp = p.with_extension("smtmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, p)?;
    Ok(())
}

// ---------- actions ----------

pub struct State {
    pub mock: Option<Mutex<crate::security::Mock>>,
    state_dir: Option<std::path::PathBuf>,
}

impl State {
    pub fn new(mock: bool, state_dir: Option<&Path>) -> Self {
        State { mock: mock.then(|| Mutex::new(crate::security::Mock::new())), state_dir: state_dir.map(Path::to_path_buf) }
    }
}

/// Install fail2ban with Server Manager's jails (a software job), or start it.
pub async fn setup(st: &'static State, sw: &'static software::State) -> Result<String> {
    if let Some(m) = &st.mock {
        if m.lock().unwrap().f2b.installed {
            m.lock().unwrap().f2b.running = true;
            return Ok("fail2ban started".into());
        }
        let r = software::start(sw, "Install fail2ban", vec![software::apt_get(&["install", "fail2ban", "python3-systemd"])]).await?;
        m.lock().unwrap().install();
        return Ok(r);
    }
    let ours = Path::new(JAIL_FILE).exists();
    // Keep an ignoreip someone already set in jail.local; mend our file if it lacks one.
    let config = if ours {
        let mut c = read_config().unwrap_or_default();
        if ensure_ignore(&mut c).await { Some(c) } else { None }
    } else {
        Some(default_config(if own_ignore() { None } else { Some(local_networks().await) }).await)
    };
    if installed() {
        if !Path::new(FILTER_FILE).exists() {
            write_atomic(FILTER_FILE, FILTER)?;
        }
        if let Some(c) = &config {
            write_atomic(JAIL_FILE, &render_config(c))?;
        }
        // Our jails read the journal (backend = systemd): fail2ban 0.11 (Ubuntu 22.04) needs
        // python3-systemd for that and doesn't pull it in, so every jail would fail to start.
        if !Path::new(PY_SYSTEMD).exists() {
            let v = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
            let cmds = vec![software::apt_get(&["update"]), software::apt_get(&["install", "python3-systemd"]), v(&["systemctl", "enable", "fail2ban"]), v(&["systemctl", "restart", "fail2ban"])];
            return software::start(sw, "Install python3-systemd for fail2ban", cmds).await;
        }
        let out = Command::new("/usr/bin/systemctl").args(["enable", "--now", "fail2ban"]).output().await?;
        if !out.status.success() {
            bail!("starting fail2ban failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        return Ok("fail2ban started".into());
    }
    // Staged next to the job log; the job copies them in after apt installs the package.
    let dir = st.state_dir.clone().context("no state directory")?;
    let filter = dir.join("fail2ban-filter.conf");
    std::fs::write(&filter, FILTER)?;
    let v = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let mut cmds = vec![software::apt_get(&["update"]), software::apt_get(&["install", "fail2ban", "python3-systemd"])];
    cmds.push(v(&["install", "-D", "-m", "0644", &filter.display().to_string(), FILTER_FILE]));
    if let Some(c) = &config {
        let jail = dir.join("fail2ban-jail.local");
        std::fs::write(&jail, render_config(c))?;
        cmds.push(v(&["install", "-D", "-m", "0644", &jail.display().to_string(), JAIL_FILE]));
    }
    cmds.push(v(&["systemctl", "enable", "fail2ban"]));
    cmds.push(v(&["systemctl", "restart", "fail2ban"]));
    software::start(sw, "Install fail2ban", cmds).await
}

pub async fn ban(st: &State, jail: &str, ip: &str) -> Result<String> {
    if !proto::validate::jail_name(jail) || !proto::validate::ip(ip) {
        bail!("invalid jail or address");
    }
    if let Some(m) = &st.mock {
        let mut m = m.lock().unwrap();
        let j = m.f2b.jails.iter_mut().find(|j| j.name == jail).context("no such jail")?;
        if !j.banned.iter().any(|b| b == ip) {
            j.banned.push(ip.into());
            j.banned_now += 1;
            j.banned_total += 1;
        }
        m.f2b.history.insert(0, SecEvent { t: crate::security::now(), source: "fail2ban".into(), kind: "ban".into(), ip: Some(ip.into()), user: None, detail: jail.into(), failures: 0 });
        return Ok(format!("{ip} is banned in {jail}"));
    }
    client(&["set", jail, "banip", ip]).await?;
    Ok(format!("{ip} is banned in {jail}"))
}

pub async fn unban(st: &State, jail: &str, ip: &str) -> Result<String> {
    if !(jail.is_empty() || proto::validate::jail_name(jail)) || !proto::validate::ip(ip) {
        bail!("invalid jail or address");
    }
    if let Some(m) = &st.mock {
        let mut m = m.lock().unwrap();
        for j in m.f2b.jails.iter_mut().filter(|j| jail.is_empty() || j.name == jail) {
            if let Some(i) = j.banned.iter().position(|b| b == ip) {
                j.banned.remove(i);
                j.banned_now -= 1;
            }
        }
        m.f2b.history.insert(0, SecEvent { t: crate::security::now(), source: "fail2ban".into(), kind: "unban".into(), ip: Some(ip.into()), user: None, detail: if jail.is_empty() { "all".into() } else { jail.into() }, failures: 0 });
        return Ok(format!("{ip} is no longer banned"));
    }
    if jail.is_empty() {
        client(&["unban", ip]).await?;
    } else {
        client(&["set", jail, "unbanip", ip]).await?;
    }
    Ok(format!("{ip} is no longer banned{}", if jail.is_empty() { String::new() } else { format!(" in {jail}") }))
}

pub async fn configure_jail(st: &State, j: &JailSettings) -> Result<String> {
    check_settings(j)?;
    if let Some(m) = &st.mock {
        let mut m = m.lock().unwrap();
        let jails = &mut m.f2b.jails;
        match (jails.iter().position(|x| x.name == j.name), j.enabled) {
            (Some(i), false) => {
                jails.remove(i);
            }
            (Some(i), true) => {
                let x = &mut jails[i];
                (x.maxretry, x.findtime, x.bantime, x.managed) = (j.maxretry, j.findtime, j.bantime, true);
            }
            (None, true) => jails.push(Jail { name: j.name.clone(), description: description(&j.name), managed: true, maxretry: j.maxretry, findtime: j.findtime, bantime: j.bantime, ..Default::default() }),
            (None, false) => {}
        }
        return Ok(format!("{} {}", j.name, if j.enabled { "saved" } else { "turned off" }));
    }
    if !installed() {
        bail!("fail2ban isn't installed");
    }
    let mut c = read_config().unwrap_or_default();
    let fresh = !c.iter().any(|(n, _)| *n == j.name);
    let extra = if fresh && j.enabled && TEMPLATES.iter().any(|t| t.name == j.name) { template_keys(&j.name).await } else { vec![] };
    if j.name == "server-manager" && j.enabled && !Path::new(FILTER_FILE).exists() {
        write_atomic(FILTER_FILE, FILTER)?;
    }
    let keys = section(&mut c, &j.name);
    set(keys, "enabled", j.enabled.to_string());
    for (k, v) in extra {
        set(keys, &k, v);
    }
    // sshd jails made before the mode was set get it on their next save.
    if j.name == "sshd" && j.enabled && !keys.iter().any(|(k, _)| k == "mode") {
        set(keys, "mode", SSHD_MODE.into());
    }
    set(keys, "maxretry", j.maxretry.to_string());
    set(keys, "findtime", j.findtime.to_string());
    set(keys, "bantime", j.bantime.to_string());
    ensure_ignore(&mut c).await;
    apply(&c).await?;
    Ok(format!("{} {}", j.name, if j.enabled { "saved" } else { "turned off" }))
}

pub async fn set_ignore(st: &State, ips: &[String]) -> Result<String> {
    let mut list: Vec<String> = vec![];
    for ip in ips.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if !proto::validate::ip_or_cidr(ip) {
            bail!("{ip:?} isn't an address or network like 192.168.1.0/24");
        }
        if !list.iter().any(|x| x == ip) {
            list.push(ip.to_string());
        }
    }
    let list = tidy_loopback(list);
    if list.len() > 64 {
        bail!("at most 64 entries");
    }
    if let Some(m) = &st.mock {
        m.lock().unwrap().f2b.ignore = list;
        return Ok("Ignore list saved".into());
    }
    if !installed() {
        bail!("fail2ban isn't installed");
    }
    let mut c = read_config().unwrap_or_default();
    set(section(&mut c, "DEFAULT"), "ignoreip", list.join(" "));
    apply(&c).await?;
    Ok("Ignore list saved".into())
}

/// Ban lists by address: ip → jails.
pub fn bans(f: &Fail2ban) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for j in &f.jails {
        for ip in &j.banned {
            out.entry(ip.clone()).or_default().push(j.name.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_client_output() {
        let s = "Status\n|- Number of jail:\t2\n`- Jail list:\tsshd, server-manager";
        assert_eq!(parse_jail_list(s), ["sshd", "server-manager"]);
        let j = parse_jail_status(
            "sshd",
            "Status for the jail: sshd\n|- Filter\n|  |- Currently failed:\t3\n|  |- Total failed:\t57\n|  `- Journal matches:\t_COMM=sshd\n`- Actions\n   |- Currently banned:\t2\n   |- Total banned:\t9\n   `- Banned IP list:\t203.0.113.5 2001:db8::7",
        );
        assert_eq!((j.failed_now, j.failed_total, j.banned_now, j.banned_total), (3, 57, 2, 9));
        assert_eq!(j.banned, ["203.0.113.5", "2001:db8::7"]);
        assert_eq!(parse_ignore("These IP addresses/networks are ignored:\n|- 127.0.0.1/8\n|- ::1\n`- 192.168.1.0/24"), ["127.0.0.1/8", "::1", "192.168.1.0/24"]);
        assert_eq!(parse_ignore("No IP address/network is ignored"), Vec::<String>::new());
    }

    #[test]
    fn networks() {
        assert_eq!(net("127.0.0.1/8").map(net_str).as_deref(), Some("127.0.0.0/8"));
        assert_eq!(net("2001:db8:6300:7380::10/64").map(net_str).as_deref(), Some("2001:db8:6300:7380::/64"));
        assert_eq!(net("::1").map(net_str).as_deref(), Some("::1"));
        assert!(covers("127.0.0.0/8", "127.0.0.1/8") && covers("127.0.0.1/8", "127.0.0.0/8"));
        assert!(covers("fe80::/10", "fe80::/64") && covers("10.0.0.0/8", "10.0.0.0/24") && !covers("10.0.0.0/24", "10.0.0.0/8"));
        assert!(!covers("10.0.0.0/8", "::1") && !covers("::/0", "10.0.0.1"));
        // A DHCPv6 /128 is just this server; private IPv4 only; no link-local.
        assert!(!attached("2600::10".parse().unwrap(), 128) && attached("2600::".parse().unwrap(), 64));
        assert!(!attached("203.0.113.0".parse().unwrap(), 24) && !attached("fe80::".parse().unwrap(), 64));
        let ignore = ["127.0.0.0/8".to_string(), "10.0.0.0/24".into(), "::1".into()];
        assert_eq!(uncovered(vec!["fe80::/10".into(), "10.0.0.0/24".into()], &ignore), ["fe80::/10"]);
        let t = |v: &[&str]| tidy_loopback(v.iter().map(|s| s.to_string()).collect());
        assert_eq!(t(&["127.0.0.0/8", "10.0.0.0/24", "::1"]), ["10.0.0.0/24"]);
        assert_eq!(t(&["127.0.0.1/8", "::1", "127.0.0.1", "fe80::/10", "::/0"]), ["fe80::/10", "::/0"]);
    }

    #[test]
    fn parses_history() {
        let e = parse_history_line("2026-12-03 10:00:00,123 fail2ban.actions        [812]: NOTICE  [sshd] Ban 203.0.113.5", 0).unwrap();
        assert_eq!((e.kind.as_str(), e.ip.as_deref(), e.detail.as_str()), ("ban", Some("203.0.113.5"), "sshd"));
        assert_eq!(e.t, 1_796_292_000);
        assert!(parse_history_line("2026-12-03 10:00:00,123 fail2ban.filter [812]: INFO [sshd] Found 1.2.3.4", 0).is_none());
        assert_eq!(parse_history_line("2026-12-03 10:00:00,123 fail2ban.actions [812]: NOTICE [sshd] Restore Ban 198.51.100.2", 0).unwrap().ip.as_deref(), Some("198.51.100.2"));
    }

    #[test]
    fn config_round_trip() {
        let mut c = parse_config("# x\n[DEFAULT]\nignoreip = 127.0.0.1/8\n\n[sshd]\nenabled = true\nmaxretry = 5\n");
        set(section(&mut c, "sshd"), "maxretry", "3".into());
        set(section(&mut c, "recidive"), "enabled", "true".into());
        let s = render_config(&c);
        assert!(s.contains("[DEFAULT]\nignoreip = 127.0.0.1/8\n") && s.contains("[sshd]\nenabled = true\nmaxretry = 3\n") && s.ends_with("[recidive]\nenabled = true\n"), "{s}");
        assert!(check_settings(&JailSettings { name: "sshd".into(), enabled: true, maxretry: 5, findtime: 600, bantime: -1 }).is_ok());
        assert!(check_settings(&JailSettings { name: "DEFAULT".into(), enabled: true, maxretry: 5, findtime: 600, bantime: 60 }).is_err());
        assert!(check_settings(&JailSettings { name: "sshd".into(), enabled: true, maxretry: 0, findtime: 600, bantime: 60 }).is_err());
    }

    #[test]
    fn filter_matches_agent_lines() {
        // The shape fail2ban's <HOST> needs: rhost=ADDR then user=NAME at the end.
        assert!(FILTER.contains("authentication failure; rhost=<HOST> user=\\S+$"));
        assert!(FILTER.lines().nth(3).unwrap().starts_with("            ^"));
    }
}
