//! The Security page: login attacks found in the logs of the common ways in (SSH,
//! Server Manager's own login, sudo/su, a web server, the firewall), exposure checks,
//! and fail2ban's state (fail2ban.rs). Read-only apart from fail2ban: journalctl and
//! sshd -T with fixed arguments, and the tails of a few known log files.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::net::IpAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use proto::{Fail2ban, Jail, Offender, SecBucket, SecCheck, SecEvent, SecSource, SecurityOverview};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::{fail2ban, software};

/// Sources in display order; events carry the index.
const SOURCES: &[(&str, &str)] = &[("ssh", "SSH"), ("server-manager", "Server Manager"), ("sudo", "sudo / su"), ("web", "Web server"), ("firewall", "Firewall")];
const SSH: usize = 0;
const SM: usize = 1;
const SUDO: usize = 2;
const WEB: usize = 3;
const FW: usize = 4;

/// Lines read per source at most, so a flood can't stall the page.
const MAX_LINES: usize = 1_000_000;
const RECENT: usize = 300;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Fail,
    InvalidUser,
    Probe,
    Success,
    Blocked,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Fail => "fail",
            Kind::InvalidUser => "invalid_user",
            Kind::Probe => "probe",
            Kind::Success => "success",
            Kind::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Ev {
    t: i64,
    kind: Kind,
    ip: Option<IpAddr>,
    user: Option<String>,
    detail: String,
}

// ---------- time and file helpers ----------

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Seconds east of UTC for local time (log files written in local time).
pub fn local_offset() -> i64 {
    // SAFETY: localtime_r only writes into the struct we pass.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return 0;
        }
        tm.tm_gmtoff as i64
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// "2026-12-03 10:00:00" as if UTC.
pub fn parse_ymd_hms(s: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    Some(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se)
}

/// "03/Dec/2026:10:00:00 +0100" (web server logs) → Unix seconds.
fn parse_clf_time(s: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let d: i64 = s.get(0..2)?.parse().ok()?;
    let mo = MONTHS.iter().position(|m| Some(*m) == s.get(3..6))? as i64 + 1;
    let y: i64 = s.get(7..11)?.parse().ok()?;
    let h: i64 = s.get(12..14)?.parse().ok()?;
    let mi: i64 = s.get(15..17)?.parse().ok()?;
    let se: i64 = s.get(18..20)?.parse().ok()?;
    let tz = s.get(21..26)?;
    let sign = if tz.starts_with('-') { -1 } else { 1 };
    let off = sign * (tz.get(1..3)?.parse::<i64>().ok()? * 3600 + tz.get(3..5)?.parse::<i64>().ok()? * 60);
    Some(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se - off)
}

/// The last `max` bytes of a file, from a line start.
pub fn read_tail(p: &Path, max: u64) -> std::io::Result<String> {
    let mut f = std::fs::File::open(p)?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = vec![];
    f.read_to_end(&mut buf)?;
    let mut s = String::from_utf8_lossy(&buf).into_owned();
    if start > 0 {
        s = s.split_once('\n').map(|(_, r)| r.to_string()).unwrap_or_default();
    }
    Ok(s)
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' && it.peek() == Some(&'[') {
            for d in it.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn ip_of(s: &str) -> Option<IpAddr> {
    s.trim_matches(|c| c == '[' || c == ']' || c == ',').parse::<IpAddr>().ok().map(|i| i.to_canonical())
}

/// LAN, VPN, loopback and other addresses that don't come from the internet.
pub fn is_local(ip: &IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local() || (v.octets()[0] == 100 && (64..128).contains(&v.octets()[1])),
        IpAddr::V6(v) => v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// The word after `key` ("from 1.2.3.4" → 1.2.3.4).
fn after<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    s.split_once(key).and_then(|(_, r)| r.split_whitespace().next())
}

fn kv<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    s.split_whitespace().find_map(|w| w.strip_prefix(key)).filter(|v| !v.is_empty())
}

// ---------- parsers (one log line → event) ----------

/// sshd / sshd-session messages.
fn parse_ssh(t: i64, m: &str) -> Option<Ev> {
    let ev = |kind, ip: Option<IpAddr>, user: Option<&str>, detail: &str| Some(Ev { t, kind, ip, user: user.map(str::to_string), detail: detail.to_string() });
    if let Some(r) = m.strip_prefix("Failed ") {
        // "Failed password for [invalid user ]NAME from IP port N ssh2"
        let (method, r) = r.split_once(" for ")?;
        if method == "publickey" || method == "none" {
            return None; // clients trying keys one by one, not an attack in itself
        }
        let (who, rest) = r.rsplit_once(" from ")?;
        let ip = ip_of(rest.split_whitespace().next()?)?;
        let (kind, user) = match who.strip_prefix("invalid user ") {
            Some(u) => (Kind::InvalidUser, u),
            None => (Kind::Fail, who),
        };
        return ev(kind, Some(ip), Some(user), &format!("wrong {method}"));
    }
    if let Some(r) = m.strip_prefix("Invalid user ") {
        // "Invalid user NAME from IP port N" (NAME may be empty)
        let (user, rest) = r.rsplit_once("from ")?;
        let ip = ip_of(rest.split_whitespace().next()?)?;
        return ev(Kind::InvalidUser, Some(ip), Some(user.trim()), "no such user");
    }
    if let Some(r) = m.strip_prefix("Connection closed by authenticating user ").or_else(|| m.strip_prefix("Disconnected from authenticating user ")) {
        // Key-only servers: the client gave up without a key that works. Count it once.
        if m.starts_with("Disconnected") {
            return None;
        }
        let mut w = r.split_whitespace();
        let user = w.next()?;
        let ip = ip_of(w.next()?)?;
        return ev(Kind::Fail, Some(ip), Some(user), "no accepted key");
    }
    if m.contains("maximum authentication attempts exceeded for ") {
        let r = m.split_once("exceeded for ")?.1;
        let (who, rest) = r.rsplit_once(" from ")?;
        let ip = ip_of(rest.split_whitespace().next()?)?;
        return ev(Kind::Fail, Some(ip), Some(who.trim_start_matches("invalid user ")), "too many attempts");
    }
    if let Some(r) = m.strip_prefix("Accepted ") {
        // "Accepted publickey for NAME from IP port N ssh2: ED25519 SHA256:…"
        let (method, r) = r.split_once(" for ")?;
        let (user, rest) = r.rsplit_once(" from ")?;
        let ip = ip_of(rest.split_whitespace().next()?)?;
        return ev(Kind::Success, Some(ip), Some(user), method);
    }
    for (prefix, what) in [
        ("Unable to negotiate with ", "unsupported client"),
        ("Did not receive identification string from ", "no SSH handshake"),
        ("Connection closed by ", "closed before login"),
        ("Connection reset by ", "closed before login"),
    ] {
        if let Some(r) = m.strip_prefix(prefix) {
            if !m.contains("[preauth]") && prefix.starts_with("Connection") {
                return None;
            }
            let ip = ip_of(r.split_whitespace().next()?)?;
            return ev(Kind::Probe, Some(ip), None, what);
        }
    }
    if m.starts_with("banner exchange: Connection from ") {
        let ip = ip_of(after(m, "Connection from ")?)?;
        return ev(Kind::Probe, Some(ip), None, "not an SSH client");
    }
    None
}

/// server-manager-agent's login lines (auth.rs), plus the older format.
fn parse_sm(t: i64, m: &str) -> Option<Ev> {
    let m = strip_ansi(m);
    let ip = |s: &str| kv(s, "rhost=").and_then(ip_of);
    if m.contains("authentication failure; rhost=") {
        let user = kv(&m, "user=").filter(|u| *u != "(invalid)");
        return Some(Ev { t, kind: Kind::Fail, ip: ip(&m), user: user.map(str::to_string), detail: "wrong password".into() });
    }
    if m.contains("login rate limited; rhost=") {
        return Some(Ev { t, kind: Kind::Fail, ip: ip(&m), user: kv(&m, "user=").map(str::to_string), detail: "locked out (too many tries)".into() });
    }
    if m.contains("login accepted; rhost=") {
        return Some(Ev { t, kind: Kind::Success, ip: ip(&m), user: kv(&m, "user=").map(str::to_string), detail: "password".into() });
    }
    // Before 0.1.1: `login failed username=x remote=Some("1.2.3.4")`, `login username=x … role=Admin`.
    let old_ip = || m.split_once("remote=Some(\"").and_then(|(_, r)| r.split('"').next()).and_then(ip_of);
    let old_user = || kv(&m, "username=").map(str::to_string);
    if m.contains("login failed") {
        return Some(Ev { t, kind: Kind::Fail, ip: old_ip(), user: old_user(), detail: "wrong password".into() });
    }
    if m.contains("auth: login ") && m.contains("role=") {
        return Some(Ev { t, kind: Kind::Success, ip: old_ip(), user: old_user(), detail: "password".into() });
    }
    None
}

/// sudo and su: wrong passwords and users not allowed to sudo.
fn parse_sudo(t: i64, ident: &str, m: &str) -> Option<Ev> {
    if m.contains(":auth): authentication failure;") {
        let who = kv(m, "ruser=").or_else(|| kv(m, "logname=")).map(str::to_string);
        let target = kv(m, "user=").unwrap_or("?");
        return Some(Ev { t, kind: Kind::Fail, ip: kv(m, "rhost=").and_then(ip_of), user: who, detail: format!("{ident}: wrong password (to {target})") });
    }
    if m.contains("user NOT in sudoers") {
        let who = m.split_whitespace().next().map(str::to_string);
        return Some(Ev { t, kind: Kind::Fail, ip: None, user: who, detail: "sudo: not allowed to use sudo".into() });
    }
    None
}

/// Paths scanners look for: admin panels, leaked config and known exploits.
const PROBES: &[&str] = &[
    "wp-login", "xmlrpc.php", "/wp-admin", "/wp-content", "/wp-includes", "/.env", "/.git/", "/.aws", "/.ssh", "/.ds_store", "phpmyadmin", "/pma/", "/myadmin", "/cgi-bin/", "/boaform", "/hnap1", "/actuator", "phpunit", "eval-stdin", "/vendor/", "/shell", "/etc/passwd", "../", "%2e%2e", "/owa/", "/autodiscover", "/solr/", "/manager/html", "/server-status", "/remote/login", "/+cscoe+", "/global-protect", "/geoserver", "/console/", "/config.json", "/admin.php", "/setup.php", "/install.php", "/druid/", "/jenkins", "/telescope", "/_ignition", "/developmentserver", "/sftp-config.json", "/.vscode",
];

/// One combined-format access log line.
fn parse_web(line: &str) -> Option<Ev> {
    let ip = ip_of(line.split_whitespace().next()?)?;
    let ts = line.split_once('[')?.1;
    let t = parse_clf_time(ts.get(..26)?)?;
    let req = line.split('"').nth(1).unwrap_or("");
    let after_req = line.splitn(3, '"').nth(2).unwrap_or("");
    let status: u16 = after_req.split_whitespace().next()?.parse().ok()?;
    let mut parts = req.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let lower = path.to_ascii_lowercase();
    let detail = |what: &str| format!("{what}: {method} {} → {status}", path.chars().take(120).collect::<String>());
    if status == 401 {
        return Some(Ev { t, kind: Kind::Fail, ip: Some(ip), user: None, detail: detail("wrong password") });
    }
    if PROBES.iter().any(|p| lower.contains(p)) && status != 200 || (status >= 400 && lower.ends_with(".php")) {
        return Some(Ev { t, kind: Kind::Probe, ip: Some(ip), user: None, detail: detail("scanner") });
    }
    // Not HTTP at all (TLS or junk sent to a plain port).
    if status == 400 && (method.is_empty() || !method.chars().all(|c| c.is_ascii_uppercase())) {
        return Some(Ev { t, kind: Kind::Probe, ip: Some(ip), user: None, detail: "not an HTTP request".into() });
    }
    None
}

/// "[UFW BLOCK] IN=eth0 … SRC=1.2.3.4 DST=… PROTO=TCP SPT=… DPT=22 …"
fn parse_firewall(t: i64, m: &str) -> Option<Ev> {
    if !m.contains("BLOCK]") {
        return None;
    }
    let ip = ip_of(kv(m, "SRC=")?)?;
    let dst = kv(m, "DST=").and_then(ip_of);
    // Broadcast and multicast chatter from the LAN isn't an attack.
    if dst.is_some_and(|d| d.is_multicast() || matches!(d, IpAddr::V4(v) if v.is_broadcast() || v.octets()[3] == 255)) {
        return None;
    }
    let proto = kv(m, "PROTO=").unwrap_or("?");
    let port = kv(m, "DPT=").map(|p| format!(" port {p}")).unwrap_or_default();
    Some(Ev { t, kind: Kind::Blocked, ip: Some(ip), user: None, detail: format!("{proto}{port}") })
}

// ---------- reading ----------

/// journalctl in short-unix format: "SECONDS.MICROS ident[pid]: message".
async fn journal(args: &[&str], since: i64, mut each: impl FnMut(i64, &str, &str)) -> Result<Option<String>> {
    let mut child = Command::new("/usr/bin/journalctl")
        .args(["--no-pager", "--output=short-unix", "--no-hostname", "--quiet"])
        .arg(format!("--since=@{since}"))
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let deadline = Instant::now() + Duration::from_secs(25);
    let mut n = 0;
    loop {
        let next = tokio::time::timeout_at(deadline.into(), lines.next_line()).await;
        let Ok(Ok(Some(l))) = next else {
            if next.is_err() {
                return Ok(Some(format!("only the first {n} lines were read (took too long)")));
            }
            break;
        };
        n += 1;
        if n > MAX_LINES {
            return Ok(Some(format!("only the first {MAX_LINES} lines were read")));
        }
        let Some((ts, rest)) = l.split_once(' ') else { continue };
        let Some(t) = ts.split('.').next().and_then(|s| s.parse::<i64>().ok()) else { continue };
        let Some((ident, msg)) = rest.split_once(": ") else { continue };
        let ident = ident.split('[').next().unwrap_or(ident);
        each(t, ident, msg);
    }
    let _ = child.wait().await;
    Ok(None)
}

pub async fn sshd_config() -> Option<Vec<(String, String)>> {
    if !Path::new("/usr/sbin/sshd").exists() {
        return None;
    }
    let out = Command::new("/usr/sbin/sshd").arg("-T").output().await.ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split_once(' ').map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_string())))
            .collect(),
    )
}

// ---------- aggregation ----------

#[derive(Default)]
struct Agg {
    failures: u32,
    sources: Vec<usize>,
    users: HashMap<String, u32>,
    first: i64,
    last: i64,
    succeeded: bool,
}

struct Scan {
    since: i64,
    bucket: i64,
    counts: Vec<Vec<u32>>,
    per_source: Vec<(u32, std::collections::HashSet<IpAddr>)>,
    offenders: HashMap<IpAddr, Agg>,
    successes: HashMap<IpAddr, ()>,
    recent: Vec<std::collections::VecDeque<SecEvent>>,
    logins: std::collections::VecDeque<SecEvent>,
    present: Vec<bool>,
    notes: Vec<Option<String>>,
}

impl Scan {
    fn new(since: i64, hours: u32, bucket: i64) -> Self {
        let n = (hours as i64 * 3600 / bucket) as usize + 1;
        Scan {
            since,
            bucket,
            counts: vec![vec![0; SOURCES.len()]; n],
            per_source: (0..SOURCES.len()).map(|_| (0, Default::default())).collect(),
            offenders: HashMap::new(),
            successes: HashMap::new(),
            recent: (0..SOURCES.len()).map(|_| Default::default()).collect(),
            logins: Default::default(),
            present: vec![false; SOURCES.len()],
            notes: vec![None; SOURCES.len()],
        }
    }

    fn add(&mut self, src: usize, e: Ev) {
        if e.t < self.since {
            return;
        }
        let se = SecEvent { t: e.t, source: SOURCES[src].0.into(), kind: e.kind.name().into(), ip: e.ip.map(|i| i.to_string()), user: e.user.clone(), detail: e.detail.clone() };
        if e.kind == Kind::Success {
            if let Some(ip) = e.ip {
                self.successes.insert(ip, ());
            }
            self.logins.push_back(se);
            if self.logins.len() > 50 {
                self.logins.pop_front();
            }
            return;
        }
        let b = ((e.t - self.since) / self.bucket) as usize;
        if let Some(row) = self.counts.get_mut(b) {
            row[src] += 1;
        }
        let ps = &mut self.per_source[src];
        ps.0 += 1;
        if let Some(ip) = e.ip {
            ps.1.insert(ip);
            let a = self.offenders.entry(ip).or_insert_with(|| Agg { first: e.t, ..Default::default() });
            a.failures += 1;
            a.first = a.first.min(e.t);
            a.last = a.last.max(e.t);
            if !a.sources.contains(&src) {
                a.sources.push(src);
            }
            if let Some(u) = e.user.as_ref().filter(|u| !u.is_empty()) {
                if a.users.len() < 50 || a.users.contains_key(u) {
                    *a.users.entry(u.chars().take(40).collect()).or_default() += 1;
                }
            }
        }
        let cap = if src == FW { 100 } else { RECENT };
        let q = &mut self.recent[src];
        q.push_back(se);
        if q.len() > cap {
            q.pop_front();
        }
    }

    fn finish(mut self, hours: u32, bans: &HashMap<String, Vec<String>>) -> SecurityOverview {
        for (ip, a) in self.offenders.iter_mut() {
            a.succeeded = self.successes.contains_key(ip);
        }
        let mut offenders: Vec<Offender> = self
            .offenders
            .into_iter()
            .map(|(ip, a)| {
                let mut users: Vec<(String, u32)> = a.users.into_iter().collect();
                users.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
                let ip_s = ip.to_string();
                Offender {
                    banned: bans.get(&ip_s).cloned().unwrap_or_default(),
                    ip: ip_s,
                    failures: a.failures,
                    sources: a.sources.iter().map(|s| SOURCES[*s].0.to_string()).collect(),
                    users: users.into_iter().take(8).map(|u| u.0).collect(),
                    first: a.first,
                    last: a.last,
                    succeeded: a.succeeded,
                    local: is_local(&ip),
                }
            })
            .collect();
        // Login attempts outrank firewall noise; then most attempts, then most recent.
        let serious = |o: &Offender| o.sources.iter().any(|s| s != "firewall");
        offenders.sort_by(|a, b| serious(b).cmp(&serious(a)).then(b.failures.cmp(&a.failures)).then(b.last.cmp(&a.last)).then(a.ip.cmp(&b.ip)));
        offenders.truncate(100);
        let mut events: Vec<SecEvent> = self.recent.into_iter().flatten().collect();
        events.sort_by(|a, b| b.t.cmp(&a.t));
        // Sources are read one after another, so sort by time: newest first.
        let mut logins: Vec<SecEvent> = self.logins.into_iter().collect();
        logins.sort_by(|a, b| b.t.cmp(&a.t));
        let sources = SOURCES
            .iter()
            .enumerate()
            .map(|(i, (id, label))| SecSource { id: id.to_string(), label: label.to_string(), present: self.present[i], failures: self.per_source[i].0, ips: self.per_source[i].1.len() as u32, note: self.notes[i].clone() })
            .collect();
        let buckets = self.counts.into_iter().enumerate().map(|(i, counts)| SecBucket { t: self.since + i as i64 * self.bucket, counts }).collect();
        SecurityOverview { hours, scanned: now(), sources, buckets, bucket_secs: self.bucket as u32, offenders, events, logins, ..Default::default() }
    }
}

fn bucket_for(hours: u32) -> i64 {
    match hours {
        0..=1 => 300,
        2..=24 => 3600,
        25..=72 => 3 * 3600,
        _ => 6 * 3600,
    }
}

async fn scan_real(hours: u32) -> Scan {
    let bucket = bucket_for(hours);
    let since = (now() - hours as i64 * 3600) / bucket * bucket;
    let mut s = Scan::new(since, hours, bucket);

    s.present[SSH] = Path::new("/usr/sbin/sshd").exists();
    let mut evs = vec![];
    s.notes[SSH] = journal(&["--identifier=sshd", "--identifier=sshd-session"], since, |t, _, m| evs.extend(parse_ssh(t, m))).await.unwrap_or_else(|e| Some(format!("{e:#}")));
    evs.drain(..).for_each(|e| s.add(SSH, e));

    s.present[SM] = true;
    s.notes[SM] = journal(&["--unit=server-manager-agent.service"], since, |t, _, m| evs.extend(parse_sm(t, m))).await.unwrap_or_else(|e| Some(format!("{e:#}")));
    evs.drain(..).for_each(|e| s.add(SM, e));

    s.present[SUDO] = true;
    s.notes[SUDO] = journal(&["--identifier=sudo", "--identifier=su"], since, |t, id, m| evs.extend(parse_sudo(t, id, m))).await.unwrap_or_else(|e| Some(format!("{e:#}")));
    evs.drain(..).for_each(|e| s.add(SUDO, e));

    let logs = ["/var/log/nginx/access.log", "/var/log/apache2/access.log"];
    s.present[WEB] = logs.iter().any(|l| Path::new(l).exists());
    if !s.present[WEB] {
        s.notes[WEB] = Some("No nginx or Apache access log on this server (web servers inside containers aren't read)".into());
    }
    for l in logs {
        for f in [format!("{l}.1"), l.to_string()] {
            if let Ok(text) = read_tail(Path::new(&f), 32 << 20) {
                text.lines().filter_map(parse_web).for_each(|e| s.add(WEB, e));
            }
        }
    }

    // ufw (or anything else using its "[… BLOCK]" log prefix) logs dropped packets to the kernel log.
    let mut any = false;
    s.notes[FW] = journal(&["--dmesg", "--grep=BLOCK\\]"], since, |t, _, m| {
        any = true;
        evs.extend(parse_firewall(t, m))
    })
    .await
    .unwrap_or_else(|e| Some(format!("{e:#}")));
    s.present[FW] = any || Path::new("/usr/sbin/ufw").exists();
    if !s.present[FW] {
        s.notes[FW] = Some("No firewall that logs blocked connections (ufw)".into());
    }
    evs.drain(..).for_each(|e| s.add(FW, e));
    s
}

// ---------- checks ----------

async fn checks(ov: &SecurityOverview, f: &Fail2ban, mock: bool) -> Vec<SecCheck> {
    let mut out = vec![];
    let mut add = |id: &str, level: &str, title: String, detail: String| out.push(SecCheck { id: id.into(), level: level.into(), title, detail });

    // Someone who kept failing and then got in.
    for o in ov.offenders.iter().filter(|o| o.succeeded && !o.local && o.sources.iter().any(|s| s != "firewall")).take(5) {
        let who = ov.logins.iter().find(|l| l.ip.as_deref() == Some(&o.ip)).and_then(|l| l.user.clone()).unwrap_or_default();
        add("breach", "bad", format!("{} logged in after {} failed attempts", o.ip, o.failures), format!("A successful login{} came from an address that also failed {} times in this period. If that wasn't you, change that account's password and check its SSH keys.", if who.is_empty() { String::new() } else { format!(" as {who}") }, o.failures));
    }
    if let Some(l) = ov.logins.iter().find(|l| l.source == "ssh" && l.user.as_deref() == Some("root")) {
        add("root-login", "warn", "root logged in over SSH".into(), format!("From {} ({}). Logging in as yourself and using sudo leaves a trail of who did what.", l.ip.as_deref().unwrap_or("?"), l.detail));
    }

    let ssh = if mock { Some(vec![("passwordauthentication".to_string(), "yes".to_string()), ("permitrootlogin".into(), "without-password".into()), ("port".into(), "22".into())]) } else { sshd_config().await };
    if let Some(cfg) = &ssh {
        let get = |k: &str| cfg.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_str()).unwrap_or("");
        let ssh_attempts = ov.sources.iter().find(|s| s.id == "ssh").map(|s| s.failures).unwrap_or(0);
        if get("passwordauthentication") == "yes" {
            add("ssh-passwords", if ssh_attempts > 0 { "warn" } else { "ok" }, "SSH accepts passwords".into(), "With keys only (PasswordAuthentication no), guessing passwords gets nowhere. Until then, fail2ban's sshd jail slows guessing down.".into());
        } else {
            add("ssh-passwords", "ok", "SSH accepts keys only".into(), "Password guessing can't succeed.".into());
        }
        match get("permitrootlogin") {
            "yes" => add("ssh-root", "bad", "SSH lets root log in with a password".into(), "Set PermitRootLogin no (or prohibit-password) in /etc/ssh/sshd_config.".into()),
            "no" => add("ssh-root", "ok", "root can't log in over SSH".into(), String::new()),
            v => add("ssh-root", "ok", "root can log in over SSH with a key only".into(), format!("PermitRootLogin {v}.")),
        }
    }

    if !f.installed {
        add("fail2ban", "warn", "fail2ban isn't installed".into(), "It bans addresses that keep failing to log in. Install it below.".into());
    } else if !f.running {
        add("fail2ban", "bad", "fail2ban isn't running".into(), f.error.clone().unwrap_or_else(|| "Start it below.".into()));
    } else {
        let has = |n: &str| f.jails.iter().any(|j| j.name == n);
        if ssh.is_some() && !has("sshd") {
            add("jail-sshd", "warn", "SSH isn't protected by fail2ban".into(), "Turn on the sshd jail below.".into());
        }
        if !has("server-manager") {
            add("jail-sm", "warn", "Server Manager's login isn't protected by fail2ban".into(), "Turn on the server-manager jail below; Server Manager itself only slows guessing down for a few minutes.".into());
        }
        if f.ignore.is_empty() && !f.jails.is_empty() {
            add("f2b-ignore", "warn", "fail2ban has no never-ban list".into(), "It could ban this server's own LAN after a few mistyped passwords. Add your networks under Never ban below, or change any jail and Server Manager adds them.".into());
        }
        if (ssh.is_none() || has("sshd")) && has("server-manager") {
            add("fail2ban", "ok", format!("fail2ban is running with {} jail{}", f.jails.len(), if f.jails.len() == 1 { "" } else { "s" }), f.jails.iter().map(|j| j.name.as_str()).collect::<Vec<_>>().join(", "));
        }
    }

    let listen = if mock { "[::]:9443".to_string() } else { std::fs::read_to_string("/etc/server-manager/web.env").ok().and_then(|s| s.lines().find_map(|l| l.trim().strip_prefix("SM_LISTEN=").map(str::to_string))).unwrap_or_else(|| "[::]:9443".into()) };
    if listen.split([',', ' ']).map(str::trim).any(|a| a.starts_with("0.0.0.0") || a.starts_with("[::]")) {
        add("sm-listen", "warn", format!("Server Manager listens on every network ({listen})"), "If this server has a public address, set SM_LISTEN in /etc/server-manager/web.env to its LAN or VPN address.".into());
    }

    if !mock && Path::new("/usr/sbin/ufw").exists() {
        if let Ok(o) = Command::new("/usr/sbin/ufw").arg("status").output().await {
            let s = String::from_utf8_lossy(&o.stdout);
            if s.contains("inactive") {
                add("firewall", "warn", "The firewall (ufw) is off".into(), "Every listening service can be reached from any network this server is on.".into());
            } else if s.contains("active") {
                add("firewall", "ok", "The firewall (ufw) is on".into(), String::new());
            }
        }
    }
    // Problems first.
    let rank = |l: &str| match l {
        "bad" => 0,
        "warn" => 1,
        _ => 2,
    };
    out.sort_by_key(|c| rank(&c.level));
    out
}

// ---------- state, cache, mock ----------

pub struct State {
    cache: tokio::sync::Mutex<HashMap<u32, (Instant, SecurityOverview)>>,
}

impl State {
    pub fn new() -> Self {
        State { cache: tokio::sync::Mutex::new(HashMap::new()) }
    }
}

pub async fn overview(st: &State, f2b: &'static fail2ban::State, sw: &'static software::State, hours: u32) -> SecurityOverview {
    let hours = hours.clamp(1, 24 * 30);
    let f = fail2ban::status(f2b, sw).await;
    let bans = fail2ban::bans(&f);
    let mut ov = {
        // Logs are scanned at most every 20 s per window; fail2ban's state is always fresh.
        let mut cache = st.cache.lock().await;
        match cache.get(&hours) {
            Some((at, ov)) if at.elapsed() < Duration::from_secs(20) => ov.clone(),
            _ => {
                let scan = match &f2b.mock {
                    Some(m) => {
                        let mut s = Scan::new(0, hours, bucket_for(hours));
                        m.lock().unwrap().fill(&mut s, hours);
                        s
                    }
                    None => scan_real(hours).await,
                };
                let ov = scan.finish(hours, &HashMap::new());
                cache.insert(hours, (Instant::now(), ov.clone()));
                ov
            }
        }
    };
    for o in ov.offenders.iter_mut() {
        o.banned = bans.get(&o.ip).cloned().unwrap_or_default();
    }
    ov.checks = checks(&ov, &f, f2b.mock.is_some()).await;
    ov.fail2ban = f;
    ov
}

/// Fake logs and a fake fail2ban for development.
pub struct Mock {
    pub f2b: Fail2ban,
    seed: u64,
}

impl Mock {
    pub fn new() -> Self {
        Mock { f2b: Fail2ban::default(), seed: 0x5eed }
    }

    fn rnd(&mut self) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed
    }

    pub fn install(&mut self) {
        let jail = |name: &str, banned: &[&str], total: u32, find: i64, ban: i64| Jail {
            name: name.into(),
            description: fail2ban::description(name),
            managed: true,
            failed_now: 2,
            failed_total: total * 6,
            banned_now: banned.len() as u32,
            banned_total: total,
            banned: banned.iter().map(|s| s.to_string()).collect(),
            maxretry: 5,
            findtime: find,
            bantime: ban,
        };
        self.f2b = Fail2ban {
            installed: true,
            running: true,
            version: Some("1.1.0".into()),
            jails: vec![jail("sshd", &["203.0.113.47", "198.51.100.23"], 41, 600, 3600), jail("server-manager", &["192.0.2.88"], 3, 600, 3600), jail("recidive", &[], 2, 86400, 604800)],
            ignore: vec!["192.168.1.0/24".into()],
            history: (0..12)
                .map(|i| SecEvent { t: now() - i * 3100 - 400, source: "fail2ban".into(), kind: if i % 4 == 3 { "unban" } else { "ban" }.into(), ip: Some(format!("203.0.113.{}", 40 + i)), user: None, detail: if i % 5 == 4 { "server-manager" } else { "sshd" }.into() })
                .collect(),
            ..Default::default()
        };
    }

    fn fill(&mut self, s: &mut Scan, hours: u32) {
        let end = now();
        let bucket = bucket_for(hours);
        let since = (end - hours as i64 * 3600) / bucket * bucket;
        *s = Scan::new(since, hours, bucket);
        s.present = vec![true, true, true, false, true];
        s.notes[WEB] = Some("No nginx or Apache access log on this server (web servers inside containers aren't read)".into());
        let span = (end - since).max(1) as u64;
        let attackers: &[(&str, u32, &[&str])] = &[
            ("203.0.113.47", 380, &["root", "admin", "ubuntu", "test", "oracle", "postgres"]),
            ("198.51.100.23", 214, &["root", "user", "git", "deploy"]),
            ("2001:db8:4f::a1", 96, &["admin", "pi", "ftp"]),
            ("192.0.2.88", 9, &[]),
            ("203.0.113.9", 31, &["root"]),
            ("198.51.100.200", 12, &["support", "guest"]),
        ];
        for (ip, n, users) in attackers {
            let n = (*n as u64 * hours.min(24) as u64 / 24).max(1) as u32;
            let ip_a: IpAddr = ip.parse().unwrap();
            for _ in 0..n {
                let t = since + (self.rnd() % span) as i64;
                let r = self.rnd();
                let (src, ev) = if *ip == "192.0.2.88" {
                    (SM, Ev { t, kind: Kind::Fail, ip: Some(ip_a), user: Some(["admin", "georgi"][(r % 2) as usize].into()), detail: "wrong password".into() })
                } else if users.is_empty() || r % 7 == 0 {
                    (SSH, Ev { t, kind: Kind::Probe, ip: Some(ip_a), user: None, detail: "closed before login".into() })
                } else {
                    let u = users[(r as usize / 7) % users.len()];
                    let kind = if u == "root" || u == "admin" { Kind::Fail } else { Kind::InvalidUser };
                    (SSH, Ev { t, kind, ip: Some(ip_a), user: Some(u.into()), detail: if kind == Kind::Fail { "wrong password".into() } else { "no such user".into() } })
                };
                s.add(src, ev);
            }
        }
        // Port scans the firewall dropped.
        for i in 0..(60 * hours.min(24)) {
            let t = since + (self.rnd() % span) as i64;
            let port = [23, 3389, 445, 5900, 8080, 6379, 1433][(self.rnd() % 7) as usize];
            let ip: IpAddr = format!("198.51.100.{}", 100 + (i % 40)).parse().unwrap();
            s.add(FW, Ev { t, kind: Kind::Blocked, ip: Some(ip), user: None, detail: format!("TCP port {port}") });
        }
        // Someone's sudo typo.
        s.add(SUDO, Ev { t: end - 5400, kind: Kind::Fail, ip: None, user: Some("georgi".into()), detail: "sudo: wrong password (to georgi)".into() });
        // Legitimate logins, and one from an attacker address.
        for (i, (ip, user, src, how)) in [("192.168.1.20", "georgi", SSH, "publickey"), ("192.168.1.20", "admin", SM, "password"), ("192.168.1.31", "georgi", SSH, "publickey"), ("203.0.113.9", "root", SSH, "password")].into_iter().enumerate() {
            let t = end - 600 - i as i64 * 7000;
            if t >= since {
                s.add(src, Ev { t, kind: Kind::Success, ip: ip.parse().ok(), user: Some(user.into()), detail: how.into() });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prints this machine's real scan: `cargo test -p server-manager-agent real_scan -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn real_scan() {
        let hours = std::env::var("SM_HOURS").ok().and_then(|h| h.parse().ok()).unwrap_or(1);
        let t = Instant::now();
        let mut ov = scan_real(hours).await.finish(hours, &HashMap::new());
        ov.checks = checks(&ov, &Fail2ban::default(), false).await;
        ov.fail2ban.history = fail2ban::history(fail2ban::LOG, 300);
        println!("{}\nscan took {:?}", serde_json::to_string_pretty(&ov).unwrap(), t.elapsed());
    }

    fn ip(s: &str) -> Option<IpAddr> {
        s.parse().ok()
    }

    #[test]
    fn ssh_lines() {
        let e = parse_ssh(1, "Failed password for invalid user admin from 203.0.113.5 port 51234 ssh2").unwrap();
        assert_eq!((e.kind, e.ip, e.user.as_deref()), (Kind::InvalidUser, ip("203.0.113.5"), Some("admin")));
        let e = parse_ssh(1, "Failed password for root from 2001:db8::5 port 22 ssh2").unwrap();
        assert_eq!((e.kind, e.ip, e.user.as_deref()), (Kind::Fail, ip("2001:db8::5"), Some("root")));
        let e = parse_ssh(1, "Invalid user  from 198.51.100.7 port 4444").unwrap();
        assert_eq!((e.kind, e.ip, e.user.as_deref()), (Kind::InvalidUser, ip("198.51.100.7"), Some("")));
        let e = parse_ssh(1, "Connection closed by authenticating user git 198.51.100.7 port 4444 [preauth]").unwrap();
        assert_eq!((e.kind, e.user.as_deref()), (Kind::Fail, Some("git")));
        assert!(parse_ssh(1, "Disconnected from authenticating user git 198.51.100.7 port 4444 [preauth]").is_none());
        let e = parse_ssh(1, "Accepted publickey for georgi from 192.168.1.20 port 50000 ssh2: ED25519 SHA256:abc").unwrap();
        assert_eq!((e.kind, e.user.as_deref(), e.detail.as_str()), (Kind::Success, Some("georgi"), "publickey"));
        assert_eq!(parse_ssh(1, "Connection closed by 198.51.100.9 port 1 [preauth]").unwrap().kind, Kind::Probe);
        assert!(parse_ssh(1, "Connection closed by 198.51.100.9 port 1").is_none());
        assert_eq!(parse_ssh(1, "banner exchange: Connection from 198.51.100.9 port 1: invalid format").unwrap().ip, ip("198.51.100.9"));
        assert_eq!(parse_ssh(1, "error: maximum authentication attempts exceeded for invalid user x from 198.51.100.9 port 1 ssh2 [preauth]").unwrap().user.as_deref(), Some("x"));
        assert!(parse_ssh(1, "Failed publickey for georgi from 192.168.1.20 port 5 ssh2").is_none());
        assert!(parse_ssh(1, "Server listening on 0.0.0.0 port 22.").is_none());
    }

    #[test]
    fn server_manager_lines() {
        let e = parse_sm(1, " WARN server_manager_agent::auth: authentication failure; rhost=192.0.2.8 user=bob").unwrap();
        assert_eq!((e.kind, e.ip, e.user.as_deref()), (Kind::Fail, ip("192.0.2.8"), Some("bob")));
        assert_eq!(parse_sm(1, "authentication failure; rhost=192.0.2.8 user=(invalid)").unwrap().user, None);
        assert_eq!(parse_sm(1, "INFO server_manager_agent::auth: login accepted; rhost=::ffff:10.0.0.2 user=a role=Admin").unwrap().ip, ip("10.0.0.2"));
        let old = "\x1b[33m WARN\x1b[0m \x1b[2mserver_manager_agent::auth\x1b[0m\x1b[2m:\x1b[0m login failed \x1b[3musername\x1b[0m\x1b[2m=\x1b[0mbob \x1b[3mremote\x1b[0m\x1b[2m=\x1b[0mSome(\"192.0.2.9\")";
        let e = parse_sm(1, old).unwrap();
        assert_eq!((e.kind, e.ip), (Kind::Fail, ip("192.0.2.9")));
        assert!(parse_sm(1, "INFO server_manager_agent: agent listening").is_none());
    }

    #[test]
    fn sudo_web_firewall_lines() {
        let e = parse_sudo(1, "sudo", "pam_unix(sudo:auth): authentication failure; logname=bob uid=1000 euid=0 tty=/dev/pts/0 ruser=bob rhost=  user=bob").unwrap();
        assert_eq!((e.kind, e.user.as_deref(), e.ip), (Kind::Fail, Some("bob"), None));
        assert!(parse_sudo(1, "sudo", "bob : 3 incorrect password attempts ; TTY=pts/0").is_none());
        assert!(parse_sudo(1, "sudo", "eve : user NOT in sudoers ; TTY=pts/0 ; PWD=/ ; USER=root ; COMMAND=/bin/sh").is_some());

        let w = r#"203.0.113.5 - - [03/Dec/2026:10:00:00 +0100] "GET /wp-login.php HTTP/1.1" 404 162 "-" "Mozilla/5.0""#;
        let e = parse_web(w).unwrap();
        assert_eq!((e.kind, e.t), (Kind::Probe, 1_796_288_400));
        assert_eq!(parse_web(r#"203.0.113.5 - bob [03/Dec/2026:10:00:00 +0000] "GET /private HTTP/1.1" 401 0 "-" "x""#).unwrap().kind, Kind::Fail);
        assert!(parse_web(r#"192.168.1.2 - - [03/Dec/2026:10:00:00 +0000] "GET / HTTP/1.1" 200 512 "-" "x""#).is_none());
        assert_eq!(parse_web(r#"203.0.113.5 - - [03/Dec/2026:10:00:00 +0000] "\x16\x03\x01" 400 150 "-" "-""#).unwrap().kind, Kind::Probe);

        let f = parse_firewall(1, "[UFW BLOCK] IN=enp5s0 OUT= MAC=aa SRC=198.51.100.4 DST=192.168.1.10 LEN=44 PROTO=TCP SPT=4 DPT=3389 WINDOW=1").unwrap();
        assert_eq!((f.kind, f.ip, f.detail.as_str()), (Kind::Blocked, ip("198.51.100.4"), "TCP port 3389"));
        assert!(parse_firewall(1, "[UFW BLOCK] IN=enp5s0 SRC=192.168.1.5 DST=224.0.0.251 PROTO=UDP DPT=5353").is_none());
        assert!(parse_firewall(1, "[UFW BLOCK] IN=enp5s0 SRC=192.168.1.5 DST=192.168.1.255 PROTO=UDP DPT=137").is_none());
    }

    #[test]
    fn aggregates() {
        let mut s = Scan::new(1000, 1, 300);
        let a = ip("203.0.113.5");
        for i in 0..3 {
            s.add(SSH, Ev { t: 1000 + i * 400, kind: Kind::Fail, ip: a, user: Some("root".into()), detail: String::new() });
        }
        s.add(SSH, Ev { t: 1500, kind: Kind::Success, ip: a, user: Some("root".into()), detail: "password".into() });
        s.add(FW, Ev { t: 1100, kind: Kind::Blocked, ip: ip("198.51.100.1"), user: None, detail: String::new() });
        s.add(SSH, Ev { t: 10, kind: Kind::Fail, ip: a, user: None, detail: String::new() }); // before the window
        let mut bans = HashMap::new();
        bans.insert("203.0.113.5".to_string(), vec!["sshd".to_string()]);
        let ov = s.finish(1, &bans);
        assert_eq!(ov.offenders[0].ip, "203.0.113.5");
        assert_eq!((ov.offenders[0].failures, ov.offenders[0].succeeded, ov.offenders[0].banned.len()), (3, true, 1));
        assert_eq!(ov.sources[0].failures, 3);
        assert_eq!(ov.buckets[0].counts[SSH] + ov.buckets[1].counts[SSH] + ov.buckets[2].counts[SSH], 3);
        assert_eq!(ov.logins.len(), 1);
        assert!(is_local(&"192.168.1.2".parse().unwrap()) && is_local(&"fd00::1".parse().unwrap()) && !is_local(&"203.0.113.5".parse().unwrap()));
    }

    #[test]
    fn times() {
        assert_eq!(parse_ymd_hms("1970-01-02 00:00:00"), Some(86400));
        assert_eq!(parse_clf_time("01/Jan/1970:01:00:00 +0100"), Some(0));
    }
}
