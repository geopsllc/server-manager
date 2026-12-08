//! Processes from /proc: CPU, memory and I/O rates (sampled between calls),
//! what each belongs to (service, container, VM, session), details, signals
//! and nice values.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use proto::{Proc, ProcDetail, ProcOverview, ProcSignal, ProcSocket};

/// Two pages polling at once share one sample instead of halving each other's interval.
const REUSE: Duration = Duration::from_millis(900);
const MAX_FILES: usize = 300;
/// Most sockets one details request lists.
const MAX_SOCKETS: usize = 500;
/// smaps_rollup walks the page tables, so each process is re-read only this often.
const SMAPS_EVERY: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct State {
    pub mock: Option<Mutex<crate::mock_procs::Fake>>,
    /// pid → (start ticks, cpu ticks, read bytes, write bytes) at `at`.
    prev: Mutex<(Option<Instant>, HashMap<u32, (u64, u64, u64, u64)>)>,
    last: Mutex<Option<(Instant, ProcOverview)>>,
    /// pid → (start ticks, read at, pss) from smaps_rollup.
    smaps: Mutex<HashMap<u32, (u64, Instant, u64)>>,
    /// Docker container id → name, refreshed every few seconds.
    containers: Mutex<(Option<Instant>, HashMap<String, String>)>,
}

impl State {
    pub fn new(mock: bool) -> Self {
        State { mock: mock.then(|| Mutex::new(crate::mock_procs::Fake::new())), ..Default::default() }
    }
}

/// One /proc/<pid> read, before rates.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Raw {
    pub pid: u32,
    pub ppid: u32,
    pub uid: u32,
    pub name: String,
    pub cmd: String,
    pub state: String,
    pub threads: u32,
    pub nice: i32,
    /// utime + stime, in clock ticks.
    pub ticks: u64,
    pub started: u64,
    pub rss_pages: u64,
    pub read: u64,
    pub write: u64,
    pub cgroup: String,
}

/// Fields of /proc/<pid>/stat after the command name (which may contain spaces and parentheses).
pub fn parse_stat(s: &str) -> Option<(String, Vec<&str>)> {
    let open = s.find('(')?;
    let close = s.rfind(')')?;
    let name = s.get(open + 1..close)?.to_string();
    Some((name, s.get(close + 2..)?.split_whitespace().collect()))
}

fn read_raw(dir: &Path, pid: u32) -> Option<Raw> {
    use std::os::unix::fs::MetadataExt;
    let stat = std::fs::read_to_string(dir.join("stat")).ok()?;
    let (name, f) = parse_stat(&stat)?;
    let num = |i: usize| f.get(i).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
    let cmd = std::fs::read(dir.join("cmdline")).map(|b| b.split(|&c| c == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let io = std::fs::read_to_string(dir.join("io")).unwrap_or_default();
    let io_field = |k: &str| io.lines().find_map(|l| l.strip_prefix(k)?.trim().parse::<u64>().ok()).unwrap_or(0);
    // The kernel cuts names at 15 bytes; the program's own path has the rest.
    let name = match cmd.split(' ').next().and_then(|a| a.rsplit('/').next()) {
        Some(full) if name.len() == 15 && full.len() > 15 && full.starts_with(&name) => full.to_string(),
        _ => name,
    };
    let cgroup = std::fs::read_to_string(dir.join("cgroup")).ok().and_then(|c| c.lines().find_map(|l| l.strip_prefix("0::").map(str::to_string))).unwrap_or_default();
    Some(Raw {
        pid,
        ppid: num(1) as u32,
        uid: std::fs::metadata(dir).map(|m| m.uid()).unwrap_or(0),
        name,
        cmd,
        state: f.first().unwrap_or(&"?").to_string(),
        threads: num(17) as u32,
        nice: f.get(16).and_then(|x| x.parse().ok()).unwrap_or(0),
        ticks: num(11) + num(12),
        started: num(19),
        rss_pages: num(21),
        read: io_field("read_bytes:"),
        write: io_field("write_bytes:"),
        cgroup,
    })
}

pub fn read_all(root: &Path) -> Vec<Raw> {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            read_raw(&e.path(), pid)
        })
        .collect()
}

/// What a cgroup path says the process belongs to: (name, kind, unit), where
/// unit is the cgroup of that service / container / VM / session. Containers and
/// VMs win over anything inside them (a container running its own systemd, like
/// UniFi OS under Podman, is one program); otherwise the innermost service.
pub fn group_of(cgroup: &str, containers: &HashMap<String, String>) -> (String, String, String) {
    let parts: Vec<&str> = cgroup.split('/').filter(|p| !p.is_empty()).collect();
    let unit = |i: usize| format!("/{}", parts[..=i].join("/"));
    for (i, p) in parts.iter().enumerate() {
        // systemd driver: docker-<id>.scope / libpod-<id>.scope (Podman); cgroupfs driver: /docker/<id>
        let id = p.strip_prefix("docker-").or_else(|| p.strip_prefix("libpod-")).and_then(|x| x.strip_suffix(".scope")).filter(|x| !x.starts_with("conmon-"));
        if let Some(id) = id.or_else(|| (i > 0 && parts[i - 1] == "docker" && p.len() == 64).then_some(*p)) {
            let name = containers.get(id).cloned().unwrap_or_else(|| id.chars().take(12).collect());
            return (name, "container".into(), unit(i));
        }
        if let Some(vm) = p.strip_prefix("lxc.payload.").or_else(|| p.strip_prefix("lxc.monitor.")) {
            return (vm.to_string(), "vm".into(), unit(i));
        }
    }
    for (i, p) in parts.iter().enumerate().rev() {
        if let Some(s) = p.strip_suffix(".service") {
            // user@1000.service holds a user's own services; the inner app is more telling.
            if !s.starts_with("user@") {
                return (s.to_string(), "service".into(), unit(i));
            }
        }
        if let Some(n) = p.strip_prefix("session-").and_then(|x| x.strip_suffix(".scope")) {
            return (format!("session {n}"), "session".into(), unit(i));
        }
    }
    (String::new(), String::new(), String::new())
}

/// "/user.slice/user-1002.slice/user@1002.service/…" → (1002, that user@ path).
/// A user's own systemd and everything it runs (rootless Podman, user services).
pub fn user_manager(cgroup: &str) -> Option<(u32, String)> {
    let rest = cgroup.strip_prefix("/user.slice/user-")?;
    let (uid, rest) = rest.split_once(".slice/user@")?;
    let svc = rest.split('/').next()?;
    (svc.strip_suffix(".service")? == uid).then(|| (uid.parse().ok(), format!("/user.slice/user-{uid}.slice/user@{uid}.service"))).and_then(|(u, p)| Some((u?, p)))
}

/// [`group_of`], then inside a user manager: programs are never lumped under the
/// account. The user's services and rootless containers are lines of their own,
/// and so is anything else in its own scope (tmux, systemd-run); only the
/// manager itself (systemd --user in init.scope) is the account's line.
pub fn program_of(cgroup: &str, containers: &HashMap<String, String>, users: &HashMap<u32, String>) -> (String, String, String) {
    let (group, kind, unit) = group_of(cgroup, containers);
    let Some((uid, um)) = user_manager(cgroup) else { return (group, kind, unit) };
    if !kind.is_empty() {
        return (group, kind, unit);
    }
    if cgroup == um || cgroup.starts_with(&format!("{um}/init.scope")) {
        return (users.get(&uid).cloned().unwrap_or_else(|| uid.to_string()), "user".into(), um);
    }
    (String::new(), String::new(), cgroup.to_string())
}

/// Who each process is listed under. A user manager is one owner, named after
/// the account; when a system service started something in it (uosserver.service
/// runs `podman` as uosserver, which lives in user@1002.service), the user
/// manager is listed under that service, so the whole stack is one line.
/// `items`: (pid, ppid, group kind, unit); returns the owner key and, for merged
/// processes, the service's (name, unit) to show.
pub fn owners(items: &[(u32, u32, &str, &str)]) -> HashMap<u32, String> {
    let by_pid: HashMap<u32, (u32, &str, &str)> = items.iter().map(|&(p, pp, k, u)| (p, (pp, k, u))).collect();
    // Keyed by the user manager's own cgroup: when a system service started
    // something in it, everything in it (its user services too) is that service's.
    let mut adopt: HashMap<String, &str> = HashMap::new();
    for &(_, ppid, _, unit) in items {
        let Some((_, um)) = user_manager(unit) else { continue };
        if adopt.contains_key(&um) {
            continue;
        }
        if let Some(&(_, kind, parent_unit)) = by_pid.get(&ppid) {
            if kind == "service" && !parent_unit.starts_with("/user.slice/") {
                adopt.insert(um, parent_unit);
            }
        }
    }
    items
        .iter()
        .map(|&(p, _, _, u)| {
            let owner = user_manager(u).and_then(|(_, um)| adopt.get(&um).copied()).unwrap_or(u);
            (p, owner.to_string())
        })
        .collect()
}

/// Apply [`owners`]: merged processes take the adopting service's name and kind.
pub fn merge_owners(procs: &mut [Proc]) {
    let items: Vec<(u32, u32, String, String)> = procs.iter().map(|p| (p.pid, p.ppid, p.group_kind.clone(), p.unit.clone())).collect();
    let refs: Vec<(u32, u32, &str, &str)> = items.iter().map(|(a, b, c, d)| (*a, *b, c.as_str(), d.as_str())).collect();
    let owner = owners(&refs);
    let named: HashMap<String, String> = procs.iter().filter(|p| p.group_kind == "service").map(|p| (p.unit.clone(), p.group.clone())).collect();
    for p in procs.iter_mut() {
        let Some(o) = owner.get(&p.pid) else { continue };
        if *o != p.unit {
            if let Some(name) = named.get(o) {
                p.group = name.clone();
                p.group_kind = "service".into();
            }
        }
        p.owner = o.clone();
    }
}

/// Podman containers: conmon's command line has the id (-c) and the name (-n).
fn podman_names(raws: &[Raw]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for r in raws.iter().filter(|r| r.name == "conmon") {
        let a: Vec<&str> = r.cmd.split_whitespace().collect();
        let arg = |k: &[&str]| a.windows(2).find(|w| k.contains(&w[0])).map(|w| w[1].to_string());
        if let (Some(id), Some(name)) = (arg(&["-c", "--cid"]), arg(&["-n", "--name"])) {
            out.insert(id, name);
        }
    }
    out
}

fn users() -> HashMap<u32, String> {
    std::fs::read_to_string("/etc/passwd")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            Some((f.get(2)?.parse().ok()?, f.first()?.to_string()))
        })
        .collect()
}

/// An account name through NSS: covers what /etc/passwd doesn't, such as systemd's
/// dynamic users (gdm-greeter) and directory accounts.
#[cfg(unix)]
fn nss_name(uid: u32) -> Option<String> {
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr(), buf.len(), &mut out) };
    if rc != 0 || out.is_null() || pw.pw_name.is_null() {
        return None;
    }
    Some(unsafe { std::ffi::CStr::from_ptr(pw.pw_name) }.to_string_lossy().into_owned())
}

/// Account names for the uids seen, /etc/passwd first, NSS for the rest.
fn names_for(mut users: HashMap<u32, String>, uids: impl Iterator<Item = u32>) -> HashMap<u32, String> {
    for uid in uids {
        if !users.contains_key(&uid) {
            #[cfg(unix)]
            if let Some(n) = nss_name(uid) {
                users.insert(uid, n);
            }
        }
    }
    users
}

/// A login session's name from systemd's record of it (/run/systemd/sessions/N):
/// "georgi · SSH", "gdm-greeter · desktop", "root · console".
pub fn session_label(record: &str, fallback_user: &str) -> String {
    let get = |k: &str| record.lines().find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix('='))).unwrap_or("");
    let user = if get("USER").is_empty() { fallback_user } else { get("USER") };
    let how = match (get("SERVICE"), get("TYPE"), get("TTY")) {
        ("sshd", _, _) => "SSH".to_string(),
        (_, "x11" | "wayland" | "mir", _) => "desktop".to_string(),
        (_, _, t) if t.starts_with("tty") => "console".to_string(),
        ("systemd-user", _, _) => "user manager".to_string(),
        ("cron" | "crond", _, _) => "cron".to_string(),
        ("su" | "sudo" | "run0", _, _) => get("SERVICE").to_string(),
        ("", _, _) => "login".to_string(),
        (svc, _, _) => svc.to_string(),
    };
    format!("{user} · {how}")
}

#[cfg(target_os = "linux")]
fn sysconf(name: libc::c_int, fallback: u64) -> u64 {
    let v = unsafe { libc::sysconf(name) };
    if v > 0 { v as u64 } else { fallback }
}

fn clk_tck() -> u64 {
    #[cfg(target_os = "linux")]
    return sysconf(libc::_SC_CLK_TCK, 100);
    #[cfg(not(target_os = "linux"))]
    100
}

fn page_size() -> u64 {
    #[cfg(target_os = "linux")]
    return sysconf(libc::_SC_PAGESIZE, 4096);
    #[cfg(not(target_os = "linux"))]
    4096
}

fn boot_time() -> i64 {
    std::fs::read_to_string("/proc/stat").unwrap_or_default().lines().find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok()).unwrap_or(0)
}

fn mem_total() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("MemTotal:")?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()))
        .map(|k| k * 1024)
        .unwrap_or(0)
}

fn load() -> [f64; 3] {
    let t = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let v: Vec<f64> = t.split_whitespace().take(3).filter_map(|x| x.parse().ok()).collect();
    [v.first().copied().unwrap_or(0.0), v.get(1).copied().unwrap_or(0.0), v.get(2).copied().unwrap_or(0.0)]
}

pub fn cpus() -> u32 {
    std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1)
}

async fn container_names(st: &State, docker: &crate::docker::Engine) -> HashMap<String, String> {
    {
        let c = st.containers.lock().unwrap();
        if c.0.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return c.1.clone();
        }
    }
    let names = crate::docker::container_names(docker).await;
    *st.containers.lock().unwrap() = (Some(Instant::now()), names.clone());
    names
}

pub async fn overview(st: &State, docker: &crate::docker::Engine) -> ProcOverview {
    if let Some((t, o)) = st.last.lock().unwrap().as_ref() {
        if t.elapsed() < REUSE {
            return o.clone();
        }
    }
    let o = match &st.mock {
        Some(m) => m.lock().unwrap().overview(),
        None => sample(st, docker).await,
    };
    *st.last.lock().unwrap() = Some((Instant::now(), o.clone()));
    o
}

async fn sample(st: &State, docker: &crate::docker::Engine) -> ProcOverview {
    let raws = tokio::task::spawn_blocking(|| read_all(Path::new("/proc"))).await.unwrap_or_default();
    let mut names = container_names(st, docker).await;
    names.extend(podman_names(&raws));
    // conmon (Podman's monitor) runs outside its container's cgroup; it belongs to it.
    let conmon: HashMap<u32, String> = raws
        .iter()
        .filter(|r| r.name == "conmon")
        .filter_map(|r| {
            let a: Vec<&str> = r.cmd.split_whitespace().collect();
            Some((r.pid, a.windows(2).find(|w| w[0] == "-c" || w[0] == "--cid")?[1].to_string()))
        })
        .collect();
    let users = names_for(users(), raws.iter().map(|r| r.uid).chain(raws.iter().filter_map(|r| user_manager(&r.cgroup).map(|(u, _)| u))));
    let (tck, page, btime, ncpu) = (clk_tck(), page_size(), boot_time(), cpus());
    let now = Instant::now();
    let mut prev = st.prev.lock().unwrap();
    let dt = prev.0.map(|t| now.duration_since(t).as_secs_f64()).filter(|d| *d > 0.05);
    let mut next = HashMap::with_capacity(raws.len());
    let mut threads = 0;
    let procs = raws
        .into_iter()
        .map(|r| {
            threads += r.threads;
            let before = prev.1.get(&r.pid).filter(|p| p.0 == r.started);
            let rate = |now: u64, then: Option<u64>| match (dt, then) {
                (Some(d), Some(t)) => (now.saturating_sub(t) as f64 / d) as u64,
                _ => 0,
            };
            let cpu = match (dt, before) {
                (Some(d), Some(b)) => (r.ticks.saturating_sub(b.1) as f64 / tck as f64 / d / ncpu as f64 * 100.0) as f32,
                _ => 0.0,
            };
            next.insert(r.pid, (r.started, r.ticks, r.read, r.write));
            let (group, group_kind, unit) = program_of(&r.cgroup, &names, &users);
            let kernel = r.pid == 2 || r.ppid == 2;
            Proc {
                pid: r.pid,
                ppid: r.ppid,
                user: users.get(&r.uid).cloned().unwrap_or_else(|| r.uid.to_string()),
                cpu: (cpu * 10.0).round() / 10.0,
                mem: r.rss_pages * page,
                pss: 0,
                read_bps: rate(r.read, before.map(|b| b.2)),
                write_bps: rate(r.write, before.map(|b| b.3)),
                start_time: btime + (r.started / tck.max(1)) as i64,
                kernel,
                group,
                group_kind,
                owner: unit.clone(),
                unit,
                name: r.name,
                cmd: r.cmd,
                state: r.state,
                threads: r.threads,
                nice: r.nice,
                started: r.started,
            }
        })
        .collect();
    *prev = (Some(now), next);
    drop(prev);
    let mut procs: Vec<Proc> = procs;
    for (pid, id) in &conmon {
        let scope = format!("libpod-{id}.scope");
        let Some(owner) = procs.iter().find(|p| p.unit.ends_with(&scope)).map(|p| (p.group.clone(), p.unit.clone())) else { continue };
        if let Some(p) = procs.iter_mut().find(|p| p.pid == *pid) {
            (p.group, p.group_kind, p.unit) = (owner.0, "container".into(), owner.1);
        }
    }
    name_sessions(&mut procs, Path::new("/run/systemd/sessions"));
    merge_owners(&mut procs);
    tokio::task::block_in_place(|| add_pss(st, &mut procs));
    ProcOverview { procs, cpus: ncpu, mem_total: mem_total(), threads, load: load() }
}

/// Login sessions get named after their user and how they logged in; when two end up
/// with the same name (several SSH logins), each gets its session number too.
fn name_sessions(procs: &mut [Proc], dir: &Path) {
    let mut labels: HashMap<String, String> = HashMap::new();
    for p in procs.iter().filter(|p| p.group_kind == "session") {
        if labels.contains_key(&p.unit) {
            continue;
        }
        let id = p.unit.rsplit('/').next().and_then(|s| s.strip_prefix("session-")).and_then(|s| s.strip_suffix(".scope")).unwrap_or("");
        let record = std::fs::read_to_string(dir.join(id)).unwrap_or_default();
        labels.insert(p.unit.clone(), if record.is_empty() { format!("{} · session {id}", p.user) } else { session_label(&record, &p.user) });
    }
    let mut count: HashMap<&str, usize> = HashMap::new();
    for l in labels.values() {
        *count.entry(l.as_str()).or_default() += 1;
    }
    let dup: Vec<String> = count.into_iter().filter(|(_, n)| *n > 1).map(|(l, _)| l.to_string()).collect();
    for (unit, label) in labels.iter_mut() {
        if dup.contains(label) {
            let id = unit.rsplit('/').next().and_then(|s| s.strip_prefix("session-")).and_then(|s| s.strip_suffix(".scope")).unwrap_or("");
            *label = format!("{label} {id}");
        }
    }
    for p in procs.iter_mut().filter(|p| p.group_kind == "session") {
        if let Some(l) = labels.get(&p.unit) {
            p.group = l.clone();
        }
    }
}

/// "Pss: 123 kB" style fields of smaps / smaps_rollup, in bytes.
fn kb_field(line: &str, key: &str) -> Option<u64> {
    line.strip_prefix(key)?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok().map(|k| k * 1024)
}

/// Pss from /proc/<pid>/smaps_rollup: the process's private pages plus an even
/// share of every page it shares, so adding these up counts each page once.
pub fn parse_pss(text: &str) -> u64 {
    text.lines().find_map(|l| kb_field(l, "Pss:")).unwrap_or(0)
}

/// Fill in pss, re-reading a process's smaps_rollup at most every 10 s.
fn add_pss(st: &State, procs: &mut [Proc]) {
    let now = Instant::now();
    let mut cache = st.smaps.lock().unwrap();
    let mut seen = HashMap::with_capacity(procs.len());
    for p in procs.iter_mut().filter(|p| !p.kernel) {
        let hit = cache.get(&p.pid).filter(|c| c.0 == p.started && now.duration_since(c.1) < SMAPS_EVERY).copied();
        let entry = hit.or_else(|| {
            let t = std::fs::read_to_string(format!("/proc/{}/smaps_rollup", p.pid)).ok()?;
            Some((p.started, now, parse_pss(&t)))
        });
        if let Some(e) = entry {
            p.pss = e.2;
            seen.insert(p.pid, e);
        }
    }
    *cache = seen;
}

// ---------- detail ----------

/// "0100007F:0035" (little-endian IPv4) or 32 hex chars (IPv6) → "127.0.0.1:53".
pub fn parse_addr(s: &str) -> String {
    let Some((ip, port)) = s.split_once(':') else { return s.into() };
    let port = u16::from_str_radix(port, 16).unwrap_or(0);
    let bytes: Vec<u8> = (0..ip.len() / 2).filter_map(|i| u8::from_str_radix(&ip[i * 2..i * 2 + 2], 16).ok()).collect();
    match bytes.len() {
        4 => format!("{}.{}.{}.{}:{port}", bytes[3], bytes[2], bytes[1], bytes[0]),
        16 => {
            // Four little-endian 32-bit words.
            let mut b = [0u8; 16];
            for w in 0..4 {
                for k in 0..4 {
                    b[w * 4 + k] = bytes[w * 4 + 3 - k];
                }
            }
            let a = std::net::Ipv6Addr::from(b);
            match a.to_ipv4_mapped() {
                Some(v4) => format!("{v4}:{port}"),
                None => format!("[{a}]:{port}"),
            }
        }
        _ => s.into(),
    }
}

const TCP_STATES: &[&str] = &["", "ESTABLISHED", "SYN_SENT", "SYN_RECV", "FIN_WAIT1", "FIN_WAIT2", "TIME_WAIT", "CLOSE", "CLOSE_WAIT", "LAST_ACK", "LISTEN", "CLOSING"];

/// Inodes of IPv6 sockets that take IPv4 too (IPV6_V6ONLY off). /proc/net/tcp6
/// can't say; the kernel's sock_diag netlink interface can (what `ss` uses).
#[cfg(target_os = "linux")]
pub fn dual_stack_inodes() -> std::collections::HashSet<u64> {
    let mut out = std::collections::HashSet::new();
    for proto in [libc::IPPROTO_TCP, libc::IPPROTO_UDP] {
        let _ = diag_dump(proto as u8, &mut out);
    }
    out
}

#[cfg(not(target_os = "linux"))]
pub fn dual_stack_inodes() -> std::collections::HashSet<u64> {
    Default::default()
}

#[cfg(target_os = "linux")]
fn diag_dump(proto: u8, out: &mut std::collections::HashSet<u64>) -> Result<()> {
    use std::os::fd::{FromRawFd, OwnedFd, AsRawFd};
    const NETLINK_SOCK_DIAG: libc::c_int = 4;
    const SOCK_DIAG_BY_FAMILY: u16 = 20;
    let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, NETLINK_SOCK_DIAG) };
    if fd < 0 {
        bail!("netlink: {}", std::io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // A second is plenty; never hang a details request on this.
    let tv = libc::timeval { tv_sec: 1, tv_usec: 0 };
    unsafe { libc::setsockopt(fd.as_raw_fd(), libc::SOL_SOCKET, libc::SO_RCVTIMEO, (&tv as *const libc::timeval).cast(), std::mem::size_of::<libc::timeval>() as u32) };
    // nlmsghdr + inet_diag_req_v2 (family, protocol, ext, pad, states, 48-byte sockid).
    let mut req = Vec::with_capacity(72);
    req.extend(72u32.to_ne_bytes());
    req.extend(SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    req.extend(((libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16).to_ne_bytes());
    req.extend(1u32.to_ne_bytes());
    req.extend(0u32.to_ne_bytes());
    req.extend([libc::AF_INET6 as u8, proto, 0, 0]);
    req.extend(u32::MAX.to_ne_bytes());
    req.extend([0u8; 48]);
    let mut sa: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    sa.nl_family = libc::AF_NETLINK as u16;
    let n = unsafe { libc::sendto(fd.as_raw_fd(), req.as_ptr().cast(), req.len(), 0, (&sa as *const libc::sockaddr_nl).cast(), std::mem::size_of::<libc::sockaddr_nl>() as u32) };
    if n < 0 {
        bail!("netlink send: {}", std::io::Error::last_os_error());
    }
    let mut buf = vec![0u8; 65536];
    loop {
        let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n <= 0 {
            bail!("netlink recv: {}", std::io::Error::last_os_error());
        }
        if parse_diag(&buf[..n as usize], out) {
            return Ok(());
        }
    }
}

/// One batch of sock_diag replies: adds the inodes whose INET_DIAG_SKV6ONLY is 0.
/// True once the dump is complete (NLMSG_DONE or an error).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_diag(buf: &[u8], out: &mut std::collections::HashSet<u64>) -> bool {
    const NLMSG_ERROR: u16 = 2;
    const NLMSG_DONE: u16 = 3;
    const INET_DIAG_SKV6ONLY: u16 = 11;
    let u32_at = |b: &[u8], o: usize| b.get(o..o + 4).map(|x| u32::from_ne_bytes([x[0], x[1], x[2], x[3]]));
    let u16_at = |b: &[u8], o: usize| b.get(o..o + 2).map(|x| u16::from_ne_bytes([x[0], x[1]]));
    let mut off = 0;
    while off + 16 <= buf.len() {
        let (Some(len), Some(typ)) = (u32_at(buf, off), u16_at(buf, off + 4)) else { return true };
        let len = len as usize;
        if typ == NLMSG_DONE || typ == NLMSG_ERROR || len < 16 || off + len > buf.len() {
            return true;
        }
        // inet_diag_msg: 4 bytes, 48-byte sockid, expires, rqueue, wqueue, uid, inode.
        let m = off + 16;
        if let Some(inode) = u32_at(buf, m + 68) {
            let mut a = m + 72;
            while a + 4 <= off + len {
                let (Some(alen), Some(atyp)) = (u16_at(buf, a), u16_at(buf, a + 2)) else { break };
                if alen < 4 {
                    break;
                }
                if atyp == INET_DIAG_SKV6ONLY && buf.get(a + 4) == Some(&0) {
                    out.insert(inode as u64);
                }
                a += (alen as usize + 3) & !3;
            }
        }
        off += (len + 3) & !3;
    }
    false
}

/// Sockets in one /proc/<pid>/net/{tcp,udp}[6] table whose inode is in `inodes`.
/// An IPv6 listener on [::] that also takes IPv4 (`dual`) is shown as "tcp46" on
/// "*:port"; a connection whose ends are IPv4-mapped is shown as plain IPv4.
pub fn sockets_in(table: &str, proto: &str, inodes: &[u64], dual: &std::collections::HashSet<u64>) -> Vec<ProcSocket> {
    table
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let inode: u64 = f.get(9)?.parse().ok()?;
            if !inodes.contains(&inode) {
                return None;
            }
            let st = usize::from_str_radix(f.get(3)?, 16).unwrap_or(0);
            let state = if proto.starts_with("udp") {
                if st == 7 { "OPEN" } else { "CONNECTED" }
            } else {
                TCP_STATES.get(st).copied().unwrap_or("?")
            };
            let (mut local, remote) = (parse_addr(f.get(1)?), parse_addr(f.get(2)?));
            let mut proto = proto.to_string();
            if let Some(v4) = proto.strip_suffix('6').map(str::to_string) {
                if let Some(port) = local.strip_prefix("[::]:").map(str::to_string) {
                    if dual.contains(&inode) {
                        proto = format!("{v4}46");
                        local = format!("*:{port}");
                    }
                } else if !local.starts_with('[') && !remote.starts_with('[') {
                    // ::ffff:a.b.c.d at both ends: an IPv4 client on a dual-stack socket.
                    proto = v4;
                }
            }
            Some(ProcSocket { proto, local, remote, state: state.into(), ..Default::default() })
        })
        .collect()
}

pub async fn detail(st: &State, docker: &crate::docker::Engine, pid: u32, with: &[u32]) -> Result<ProcDetail> {
    if let Some(m) = &st.mock {
        return m.lock().unwrap().detail(pid, with);
    }
    let base = overview(st, docker).await;
    let p = base.procs.iter().find(|p| p.pid == pid).cloned().context("that process has exited")?;
    // Only processes in the list (no kernel threads), at most a thousand.
    let mut others: Vec<(u32, String)> = with.iter().filter(|&&w| w != pid).filter_map(|w| base.procs.iter().find(|x| x.pid == *w && !x.kernel)).map(|x| (x.pid, x.name.clone())).take(1024).collect();
    others.sort();
    others.dedup();
    tokio::task::spawn_blocking(move || detail_blocking(p, &others, &base.procs)).await?
}

/// Socket inodes a process has open.
fn socket_inodes(pid: u32) -> Vec<u64> {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let t = std::fs::read_link(e.path()).ok()?;
            t.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok()
        })
        .collect()
}

/// Sockets of one process, reading its network namespace's tables once per
/// namespace (`tables`) and skipping sockets already listed (`seen`).
fn proc_sockets(
    pid: u32,
    name: &str,
    inodes: Vec<u64>,
    dual: &std::collections::HashSet<u64>,
    tables: &mut HashMap<String, Vec<(&'static str, String)>>,
    seen: &mut std::collections::HashSet<u64>,
) -> Vec<ProcSocket> {
    let inodes: Vec<u64> = inodes.into_iter().filter(|i| seen.insert(*i)).collect();
    if inodes.is_empty() {
        return vec![];
    }
    let ns = std::fs::read_link(format!("/proc/{pid}/ns/net")).map(|l| l.display().to_string()).unwrap_or_else(|_| format!("pid{pid}"));
    let t = tables.entry(ns).or_insert_with(|| {
        ["tcp", "tcp6", "udp", "udp6"].into_iter().map(|proto| (proto, std::fs::read_to_string(format!("/proc/{pid}/net/{proto}")).unwrap_or_default())).collect()
    });
    let mut out = vec![];
    for (proto, table) in t.iter() {
        for mut s in sockets_in(table, proto, &inodes, dual) {
            s.pid = pid;
            s.name = name.to_string();
            out.push(s);
        }
    }
    out
}

fn detail_blocking(p: Proc, others: &[(u32, String)], all: &[Proc]) -> Result<ProcDetail> {
    let dir = PathBuf::from(format!("/proc/{}", p.pid));
    let cmdline = std::fs::read(dir.join("cmdline")).map(|b| b.split(|&c| c == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect()).unwrap_or_default();
    let link = |n: &str| std::fs::read_link(dir.join(n)).map(|l| l.display().to_string()).unwrap_or_default();
    let status = std::fs::read_to_string(dir.join("status")).unwrap_or_default();
    let kb = |k: &str| status.lines().find_map(|l| l.strip_prefix(k)?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()).unwrap_or(0) * 1024;
    let io = std::fs::read_to_string(dir.join("io")).unwrap_or_default();
    let io_field = |k: &str| io.lines().find_map(|l| l.strip_prefix(k)?.trim().parse::<u64>().ok()).unwrap_or(0);
    let mut files = vec![];
    let mut inodes = vec![];
    let (mut fd_count, mut other) = (0u32, 0u32);
    for e in std::fs::read_dir(dir.join("fd")).into_iter().flatten().flatten() {
        fd_count += 1;
        let Ok(t) = std::fs::read_link(e.path()) else { continue };
        let t = t.display().to_string();
        if let Some(i) = t.strip_prefix("socket:[").and_then(|x| x.strip_suffix(']')) {
            inodes.extend(i.parse::<u64>().ok());
        } else if t.starts_with('/') && !t.starts_with("/dev/null") {
            if files.len() < MAX_FILES && !files.contains(&t) {
                files.push(t);
            }
        } else {
            other += 1;
        }
    }
    files.sort();
    // The program's sockets: the main process's first, then the rest of its
    // processes' (a container's listener is often a child of its init).
    let dual = dual_stack_inodes();
    let (mut tables, mut seen) = (HashMap::new(), std::collections::HashSet::new());
    let mut sockets = proc_sockets(p.pid, &p.name, inodes, &dual, &mut tables, &mut seen);
    for (pid, name) in others {
        if sockets.len() >= MAX_SOCKETS {
            break;
        }
        sockets.extend(proc_sockets(*pid, name, socket_inodes(*pid), &dual, &mut tables, &mut seen));
    }
    sockets.sort_by(|a, b| (a.state != "LISTEN", &a.proto, &a.local, &a.remote).cmp(&(b.state != "LISTEN", &b.proto, &b.local, &b.remote)));
    sockets.dedup_by(|a, b| (&a.proto, &a.local, &a.remote, &a.state) == (&b.proto, &b.local, &b.remote, &b.state));
    sockets.truncate(MAX_SOCKETS);
    Ok(ProcDetail {
        cmdline,
        exe: link("exe"),
        cwd: link("cwd"),
        cgroup: std::fs::read_to_string(dir.join("cgroup")).ok().and_then(|c| c.lines().find_map(|l| l.strip_prefix("0::").map(str::to_string))).unwrap_or_default(),
        virt: kb("VmSize:"),
        swap: kb("VmSwap:"),
        read_total: io_field("read_bytes:"),
        write_total: io_field("write_bytes:"),
        fd_count,
        files,
        sockets,
        other_fds: other,
        children: all.iter().filter(|c| c.ppid == p.pid).count() as u32,
        proc: p,
    })
}

// ---------- signals and nice ----------

/// The process must still be the one the user saw, and not one we can't safely touch.
fn check_target(pid: u32, started: u64) -> Result<()> {
    if pid <= 2 {
        bail!("PID {pid} is part of the kernel / init and can't be signalled here");
    }
    if pid == std::process::id() {
        bail!("that's the Server Manager agent itself; restart it from Services instead");
    }
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).map_err(|_| anyhow::anyhow!("PID {pid} has already exited"))?;
    let (_, f) = parse_stat(&stat).context("unreadable process")?;
    if f.get(19).and_then(|x| x.parse::<u64>().ok()) != Some(started) {
        bail!("PID {pid} is now a different process (the old one exited); refresh and try again");
    }
    if f.get(1) == Some(&"2") {
        bail!("kernel threads can't be signalled");
    }
    Ok(())
}

pub fn signal(st: &State, pid: u32, started: u64, sig: ProcSignal) -> Result<String> {
    if let Some(m) = &st.mock {
        *st.last.lock().unwrap() = None;
        return m.lock().unwrap().signal(pid, sig);
    }
    check_target(pid, started)?;
    send(pid, sig)?;
    *st.last.lock().unwrap() = None;
    Ok(match sig {
        ProcSignal::Term => format!("Asked PID {pid} to exit (SIGTERM)"),
        ProcSignal::Kill => format!("Killed PID {pid} (SIGKILL)"),
        ProcSignal::Hup => format!("Sent SIGHUP to PID {pid}"),
        ProcSignal::Int => format!("Sent SIGINT to PID {pid}"),
        ProcSignal::Stop => format!("Paused PID {pid} (SIGSTOP)"),
        ProcSignal::Cont => format!("Resumed PID {pid} (SIGCONT)"),
    })
}

/// Every descendant of `pid` (not `pid` itself), from a fresh look at /proc.
fn descendants(pid: u32) -> Vec<(u32, String)> {
    let mut kids: HashMap<u32, Vec<(u32, String)>> = HashMap::new();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(p) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{p}/stat")) else { continue };
        let Some((name, f)) = parse_stat(&stat) else { continue };
        if let Some(pp) = f.get(1).and_then(|x| x.parse::<u32>().ok()) {
            kids.entry(pp).or_default().push((p, name));
        }
    }
    let mut out = vec![];
    let mut todo = vec![pid];
    while let Some(p) = todo.pop() {
        for (c, name) in kids.get(&p).into_iter().flatten() {
            if *c != pid && !out.iter().any(|(o, _)| o == c) {
                out.push((*c, name.clone()));
                todo.push(*c);
            }
        }
    }
    out
}

/// Signal a process and everything under it. They are all frozen (SIGSTOP)
/// first, a few passes deep, so the master can't respawn workers and no child
/// can fork away mid-way; then all get the signal, then SIGCONT so a SIGTERM can
/// actually be handled.
pub fn signal_tree(st: &State, pid: u32, started: u64, sig: ProcSignal) -> Result<String> {
    if let Some(m) = &st.mock {
        *st.last.lock().unwrap() = None;
        return m.lock().unwrap().signal_tree(pid, sig);
    }
    check_target(pid, started)?;
    let me = std::process::id();
    let mut members: Vec<(u32, String)> = vec![];
    let freeze = !matches!(sig, ProcSignal::Cont);
    if freeze {
        let _ = send(pid, ProcSignal::Stop);
    }
    for _ in 0..4 {
        let found = descendants(pid);
        let new: Vec<_> = found.into_iter().filter(|(p, _)| !members.iter().any(|(m, _)| m == p)).collect();
        if new.is_empty() {
            break;
        }
        if new.iter().any(|(p, _)| *p == me) {
            if freeze {
                let _ = send(pid, ProcSignal::Cont);
                for (p, _) in &members {
                    let _ = send(*p, ProcSignal::Cont);
                }
            }
            bail!("the Server Manager agent runs under this process; restart it from Services instead");
        }
        for (p, _) in &new {
            if freeze {
                let _ = send(*p, ProcSignal::Stop);
            }
        }
        members.extend(new);
    }
    // The master first, then the rest; a process that already went is fine.
    send(pid, sig)?;
    for (p, _) in &members {
        let _ = send(*p, sig);
    }
    if freeze && sig != ProcSignal::Stop {
        let _ = send(pid, ProcSignal::Cont);
        for (p, _) in &members {
            let _ = send(*p, ProcSignal::Cont);
        }
    }
    *st.last.lock().unwrap() = None;
    let n = members.len();
    let and = if n == 0 { String::new() } else { format!(" and {n} child process{}", if n == 1 { "" } else { "es" }) };
    Ok(match sig {
        ProcSignal::Term => format!("Asked PID {pid}{and} to exit (SIGTERM)"),
        ProcSignal::Kill => format!("Killed PID {pid}{and} (SIGKILL)"),
        ProcSignal::Hup => format!("Sent SIGHUP to PID {pid}{and}"),
        ProcSignal::Int => format!("Sent SIGINT to PID {pid}{and}"),
        ProcSignal::Stop => format!("Paused PID {pid}{and}"),
        ProcSignal::Cont => format!("Resumed PID {pid}{and}"),
    })
}

/// Every PID in a cgroup and the cgroups under it.
fn cgroup_pids(dir: &Path) -> Vec<u32> {
    let mut out: Vec<u32> = std::fs::read_to_string(dir.join("cgroup.procs")).unwrap_or_default().lines().filter_map(|l| l.trim().parse().ok()).collect();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            out.extend(cgroup_pids(&e.path()));
        }
    }
    out
}

fn own_cgroup() -> String {
    std::fs::read_to_string("/proc/self/cgroup").ok().and_then(|c| c.lines().find_map(|l| l.strip_prefix("0::").map(|x| x.trim().to_string()))).unwrap_or_default()
}

/// Signal everything in one program (the cgroups of its service, container, VM,
/// session or user manager) at once. The cgroups are frozen first, so the main
/// process can't respawn workers and nothing can fork away in between; then
/// every process gets the signal and the cgroups are thawed so a SIGTERM can be
/// handled. SIGKILL goes through cgroup.kill, which the kernel applies to the
/// whole subtree atomically.
pub fn signal_units(st: &State, units: &[String], sig: ProcSignal) -> Result<String> {
    if units.is_empty() || units.len() > 8 {
        bail!("nothing to signal");
    }
    for unit in units {
        let ok = unit.starts_with('/') && !unit.contains("..") && !unit.contains("//") && {
            let (_, kind, u) = group_of(unit, &HashMap::new());
            (!kind.is_empty() && u == *unit) || user_manager(unit).is_some_and(|(_, p)| p == *unit || (unit.ends_with(".scope") && unit.starts_with(&format!("{p}/"))))
        };
        if !ok {
            bail!("{unit} isn't a service, container, VM, session, user manager or one of its scopes");
        }
    }
    if let Some(m) = &st.mock {
        *st.last.lock().unwrap() = None;
        return m.lock().unwrap().signal_units(units, sig);
    }
    let mine = own_cgroup();
    if units.iter().any(|u| mine == *u || mine.starts_with(&format!("{u}/"))) {
        bail!("the Server Manager agent runs there; restart it from Services instead");
    }
    let dirs: Vec<PathBuf> = units.iter().map(|u| Path::new("/sys/fs/cgroup").join(u.trim_start_matches('/'))).filter(|d| d.join("cgroup.procs").exists()).collect();
    let n: usize = dirs.iter().map(|d| cgroup_pids(d).len()).sum();
    if n == 0 {
        bail!("it has no processes left");
    }
    let count = format!("{n} process{}", if n == 1 { "" } else { "es" });
    *st.last.lock().unwrap() = None;
    if sig == ProcSignal::Kill && dirs.iter().all(|d| d.join("cgroup.kill").exists()) {
        for d in &dirs {
            std::fs::write(d.join("cgroup.kill"), "1").context("cgroup.kill")?;
        }
        return Ok(format!("Killed {count} (SIGKILL)"));
    }
    let freeze = !matches!(sig, ProcSignal::Stop | ProcSignal::Cont);
    let frozen: Vec<&PathBuf> = if freeze { dirs.iter().filter(|d| std::fs::write(d.join("cgroup.freeze"), "1").is_ok()).collect() } else { vec![] };
    for _ in 0..40 {
        if frozen.iter().all(|d| std::fs::read_to_string(d.join("cgroup.events")).unwrap_or_default().lines().any(|l| l.trim() == "frozen 1")) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    for d in &dirs {
        for pid in cgroup_pids(d) {
            let _ = send(pid, sig);
        }
    }
    for d in &frozen {
        let _ = std::fs::write(d.join("cgroup.freeze"), "0");
    }
    Ok(match sig {
        ProcSignal::Term => format!("Asked {count} to exit (SIGTERM)"),
        ProcSignal::Kill => format!("Killed {count} (SIGKILL)"),
        ProcSignal::Hup => format!("Sent SIGHUP to {count}"),
        ProcSignal::Int => format!("Sent SIGINT to {count}"),
        ProcSignal::Stop => format!("Paused {count}"),
        ProcSignal::Cont => format!("Resumed {count}"),
    })
}

#[cfg(target_os = "linux")]
fn send(pid: u32, sig: ProcSignal) -> Result<()> {
    let s = match sig {
        ProcSignal::Term => libc::SIGTERM,
        ProcSignal::Kill => libc::SIGKILL,
        ProcSignal::Hup => libc::SIGHUP,
        ProcSignal::Int => libc::SIGINT,
        ProcSignal::Stop => libc::SIGSTOP,
        ProcSignal::Cont => libc::SIGCONT,
    };
    if unsafe { libc::kill(pid as libc::pid_t, s) } != 0 {
        bail!("couldn't signal PID {pid}: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn send(_: u32, _: ProcSignal) -> Result<()> {
    bail!("signals are only supported on Linux")
}

pub fn renice(st: &State, pid: u32, started: u64, nice: i32) -> Result<String> {
    if !(-20..=19).contains(&nice) {
        bail!("nice values go from -20 (highest priority) to 19 (lowest)");
    }
    if let Some(m) = &st.mock {
        *st.last.lock().unwrap() = None;
        return m.lock().unwrap().renice(pid, nice);
    }
    check_target(pid, started)?;
    // Linux applies nice per thread.
    let tids: Vec<u32> = std::fs::read_dir(format!("/proc/{pid}/task")).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect();
    for tid in if tids.is_empty() { vec![pid] } else { tids } {
        set_nice(tid, nice)?;
    }
    *st.last.lock().unwrap() = None;
    Ok(format!("PID {pid} now runs at nice {nice}"))
}

#[cfg(target_os = "linux")]
fn set_nice(tid: u32, nice: i32) -> Result<()> {
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, nice) } != 0 {
        let e = std::io::Error::last_os_error();
        // A thread that just exited is fine.
        if e.raw_os_error() != Some(libc::ESRCH) {
            bail!("couldn't renice thread {tid}: {e}");
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn set_nice(_: u32, _: i32) -> Result<()> {
    bail!("renice is only supported on Linux")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_with_odd_names() {
        let s = "1234 (tmux: server) S 1 1234 1234 0 -1 4194560 100 0 0 0 250 75 0 0 20 0 3 0 98765 12345678 2048 18446744073709551615";
        let (name, f) = parse_stat(s).unwrap();
        assert_eq!(name, "tmux: server");
        assert_eq!((f[0], f[1], f[11], f[12], f[16], f[17], f[19], f[21]), ("S", "1", "250", "75", "0", "3", "98765", "2048"));
        let (name, _) = parse_stat("9 (a) b)) R 1 0").unwrap();
        assert_eq!(name, "a) b)");
    }

    #[test]
    fn groups() {
        let c: HashMap<String, String> = [("a".repeat(64), "scrypted".to_string())].into();
        let g = |p: &str| group_of(p, &c);
        let s = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
        let dk = format!("/system.slice/docker-{}.scope", "a".repeat(64));
        assert_eq!(g(&dk), s("scrypted", "container", &dk));
        assert_eq!(g(&format!("/docker/{}", "b".repeat(64))).1, "container");
        assert_eq!(g("/system.slice/smbd.service"), s("smbd", "service", "/system.slice/smbd.service"));
        assert_eq!(g("/user.slice/user-1000.slice/session-4.scope"), s("session 4", "session", "/user.slice/user-1000.slice/session-4.scope"));
        assert_eq!(session_label("UID=1000\nUSER=alice\nTYPE=tty\nCLASS=user\nSERVICE=sshd\n", "x"), "alice · SSH");
        assert_eq!(session_label("USER=gdm-greeter\nTYPE=wayland\nSERVICE=gdm-launch-environment\nTTY=tty1\n", "x"), "gdm-greeter · desktop");
        assert_eq!(session_label("USER=root\nTYPE=tty\nSERVICE=login\nTTY=tty2\n", "x"), "root · console");
        assert_eq!(session_label("SERVICE=systemd-user\n", "bob"), "bob · user manager");
        assert_eq!(g("/user.slice/user-1000.slice/user@1000.service/app.slice/syncthing.service"), s("syncthing", "service", "/user.slice/user-1000.slice/user@1000.service/app.slice/syncthing.service"));
        assert_eq!(g("/lxc.payload.web/init.scope"), s("web", "vm", "/lxc.payload.web"));
        assert_eq!(g("/init.scope"), s("", "", ""));
        // A Podman container running its own systemd is one program, not its inner services.
        let pod = "/user.slice/user-1002.slice/user@1002.service/user.slice/libpod-e0e7.scope";
        assert_eq!(g(&format!("{pod}/system.slice/unifi.service")), s("e0e7", "container", pod));
        assert_eq!(g(&format!("{pod}/system.slice/system-postgresql.slice/postgresql@14-main.service")).2, pod);
    }

    #[test]
    fn user_manager_programs_are_their_own_lines() {
        let users: HashMap<u32, String> = [(1000, "ice".to_string())].into();
        let pg = |c: &str| program_of(c, &HashMap::new(), &users);
        let um = "/user.slice/user-1000.slice/user@1000.service";
        let relay = format!("{um}/app.slice/myapp-worker.service");
        assert_eq!(pg(&relay), ("myapp-worker".into(), "service".into(), relay.clone()));
        let dbus = format!("{um}/session.slice/dbus.service");
        assert_eq!(pg(&dbus).1, "service");
        assert_eq!(pg(&format!("{um}/init.scope")), ("ice".into(), "user".into(), um.to_string()));
        let tmux = format!("{um}/app.slice/tmux-spawn-6f1e.scope");
        assert_eq!(pg(&tmux), (String::new(), String::new(), tmux.clone()));
        let pod = format!("{um}/user.slice/libpod-e0e7.scope");
        assert_eq!(pg(&format!("{pod}/container")).1, "container");
        // Outside user managers nothing changes.
        assert_eq!(pg("/system.slice/smbd.service").1, "service");
        assert_eq!(pg("/user.slice/user-1000.slice/session-4.scope").1, "session");
    }

    #[test]
    fn owners_merge_user_manager_into_its_service() {
        let um = "/user.slice/user-1002.slice/user@1002.service";
        assert_eq!(user_manager(&format!("{um}/user.slice/libpod-e0e7.scope/system.slice/unifi.service")), Some((1002, um.to_string())));
        assert_eq!(user_manager("/user.slice/user-1000.slice/session-4.scope"), None);
        assert_eq!(user_manager("/user.slice/user-1000.slice/user@1002.service"), None);
        let svc = "/system.slice/uosserver.service";
        let items = [
            (1434, 1, "service", svc),
            (2328, 1434, "service", svc),
            (2061, 1, "user", um),
            (2327, 1434, "user", um), // podman, started by the service
            (4337, 4300, "user", um), // java inside the container
            (2101, 1, "user", "/user.slice/user-1000.slice/user@1000.service"),
        ];
        let o = owners(&items);
        // Its own scopes and services go with it too.
        let scope = format!("{um}/user.slice/podman-pause-1.scope");
        let o2 = owners(&[(1434, 1, "service", svc), (2327, 1434, "user", um), (2400, 2061, "", scope.as_str())]);
        assert_eq!(o2[&2400], svc);
        assert_eq!(o[&2061], svc);
        assert_eq!(o[&4337], svc);
        assert_eq!(o[&2328], svc);
        assert_eq!(o[&2101], "/user.slice/user-1000.slice/user@1000.service");
    }

    #[test]
    fn pss() {
        let roll = "00400000-7ffd [rollup]\nRss:  1000 kB\nPss:   600 kB\nPss_Anon: 500 kB\nShared_Clean: 300 kB\n";
        assert_eq!(parse_pss(roll), 600 << 10);
        assert_eq!(parse_pss(""), 0);
    }

    #[test]
    fn sock_diag() {
        // Two replies (dual-stack inode 7001, v6-only 7002), then NLMSG_DONE.
        let msg = |inode: u32, v6only: u8| {
            let mut m = vec![0u8; 16 + 72];
            m[16 + 68..16 + 72].copy_from_slice(&inode.to_ne_bytes());
            m.extend(5u16.to_ne_bytes()); // rtattr len (4 + 1 byte)
            m.extend(11u16.to_ne_bytes()); // INET_DIAG_SKV6ONLY
            m.extend([v6only, 0, 0, 0]);
            let len = m.len() as u32 - 3;
            m[0..4].copy_from_slice(&len.to_ne_bytes());
            m[4..6].copy_from_slice(&20u16.to_ne_bytes());
            m
        };
        let mut buf = msg(7001, 0);
        buf.extend(msg(7002, 1));
        let mut out = Default::default();
        assert!(!parse_diag(&buf, &mut out));
        let mut done = vec![0u8; 16];
        done[0..4].copy_from_slice(&16u32.to_ne_bytes());
        done[4..6].copy_from_slice(&3u16.to_ne_bytes());
        assert!(parse_diag(&done, &mut out));
        assert_eq!(out, [7001u64].into());
    }

    #[test]
    fn sockets() {
        assert_eq!(parse_addr("0100007F:0035"), "127.0.0.1:53");
        assert_eq!(parse_addr("00000000000000000000000000000000:01BB"), "[::]:443");
        assert_eq!(parse_addr("0000000000000000FFFF00000100007F:1F90"), "127.0.0.1:8080");
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 00000000:01BD 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 4242 1 0\n   1: 0100007F:1F90 0100007F:D431 01 00000000:00000000 00:00000000 00000000     0        0 4343 1 0\n   2: 0100007F:1F91 00000000:0000 0A 0 0 0 0 0 9999\n";
        let none = Default::default();
        let s = sockets_in(tcp, "tcp", &[4242, 4343], &none);
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].local.as_str(), s[0].state.as_str()), ("0.0.0.0:445", "LISTEN"));
        assert_eq!((s[1].remote.as_str(), s[1].state.as_str()), ("127.0.0.1:54321", "ESTABLISHED"));
        // Apache: one [::]:80 listener that takes IPv4 too, and an IPv4 client on it.
        let tcp6 = "  sl  local_address rem_address st ...\n   0: 00000000000000000000000000000000:0050 00000000000000000000000000000000:0000 0A 0 0 0 0 0 7001\n   1: 00000000000000000000000000000000:0016 00000000000000000000000000000000:0000 0A 0 0 0 0 0 7002\n   2: 0000000000000000FFFF00000A00000A:0050 0000000000000000FFFF00005D00000A:84E2 01 0 0 0 0 0 7003\n";
        let dual: std::collections::HashSet<u64> = [7001].into();
        let s = sockets_in(tcp6, "tcp6", &[7001, 7002, 7003], &dual);
        assert_eq!((s[0].proto.as_str(), s[0].local.as_str()), ("tcp46", "*:80"));
        assert_eq!((s[1].proto.as_str(), s[1].local.as_str()), ("tcp6", "[::]:22"));
        assert_eq!((s[2].proto.as_str(), s[2].local.as_str(), s[2].remote.as_str()), ("tcp", "10.0.0.10:80", "10.0.0.93:34018"));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn reads_own_process() {
        let me = std::process::id();
        let r = read_all(Path::new("/proc"));
        let p = r.iter().find(|p| p.pid == me).unwrap();
        assert!(p.threads >= 1 && p.started > 0);
    }
}
