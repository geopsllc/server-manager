//! Software updates: apt.
//!
//! Reading uses plain commands (`apt list --upgradable`, `apt-get -s`),
//! cached until the package lists or the dpkg database change. Changes run in a
//! transient systemd unit (sm-software) that writes to a log file (see joblog.rs),
//! so restarting the agent (a deploy) can never kill dpkg halfway. The agent picks a
//! running job back up when it starts.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use crate::joblog;
use proto::{
    AptHistory, AptStatus, AptUpgrade, RebootRequired, SoftwareJob,
    SoftwareOverview, UnattendedUpgrades, validate,
};
use tokio::process::Command;

const UNIT: &str = "sm-software";
const EXIT_MARK: &str = "__sm_exit=";
const TITLE_MARK: &str = "## ";
const STAMP: &str = "/var/lib/apt/periodic/update-success-stamp";
/// Waits for unattended-upgrades instead of failing on the dpkg lock; keeps
/// changed config files (smb.conf and friends) as they are.
const APT_OPTS: &[&str] = &["-y", "-o", "DPkg::Lock::Timeout=600", "-o", "Dpkg::Options::=--force-confdef", "-o", "Dpkg::Options::=--force-confold", "-o", "Dpkg::Progress-Fancy=1"];
const ENV: &[(&str, &str)] = &[
    ("DEBIAN_FRONTEND", "noninteractive"),
    // List services that need a restart instead of restarting them mid-upgrade.
    ("NEEDRESTART_MODE", "l"),
    ("APT_LISTCHANGES_FRONTEND", "none"),
    ("LC_ALL", "C.UTF-8"),
];

#[derive(Clone, Default)]
struct AptCache {
    upgrades: Vec<AptUpgrade>,
    autoremove: Vec<String>,
    error: Option<String>,
}

pub struct State {
    log: PathBuf,
    pub job: Mutex<Option<SoftwareJob>>,
    apt: tokio::sync::Mutex<Option<((Option<i64>, Option<i64>, Option<i64>), AptCache)>>,
    mock: Option<Mutex<Mock>>,
    mock_log: Mutex<String>,
}

impl State {
    pub fn new(mock: bool, state_dir: Option<&Path>) -> Self {
        State {
            log: state_dir.unwrap_or(Path::new("/tmp")).join("software-job.log"),
            job: Mutex::new(None),
            apt: tokio::sync::Mutex::new(None),
            mock: mock.then(|| Mutex::new(Mock::new())),
            mock_log: Default::default(),
        }
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn mtime(p: impl AsRef<Path>) -> Option<i64> {
    let m = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(m.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64)
}

async fn output(prog: &str, args: &[&str], secs: u64) -> Result<String> {
    let name = prog.rsplit('/').next().unwrap_or(prog);
    let out = tokio::time::timeout(
        Duration::from_secs(secs),
        Command::new(prog).args(args).env("LC_ALL", "C.UTF-8").stdin(Stdio::null()).output(),
    )
    .await
    .with_context(|| format!("{name} took too long"))??;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{name} failed: {}", err.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("").trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

// ---------------- Parsing ----------------

/// `apt list --upgradable`: `bash/noble-updates,noble-security 5.2-2.1 amd64 [upgradable from: 5.2-2]`.
fn parse_upgradable(text: &str, native: &str) -> Vec<AptUpgrade> {
    let mut out = vec![];
    for l in text.lines() {
        let Some(i) = l.find("[upgradable from: ") else { continue };
        let from = l[i + 18..].trim().trim_end_matches(']').to_string();
        let mut it = l[..i].split_whitespace();
        let (Some(ns), Some(to), Some(arch)) = (it.next(), it.next(), it.next()) else { continue };
        let (name, origin) = ns.split_once('/').unwrap_or((ns, ""));
        let name = if arch == "all" || arch == native { name.to_string() } else { format!("{name}:{arch}") };
        out.push(AptUpgrade {
            name,
            from,
            to: to.to_string(),
            origin: origin.replace(',', ", "),
            security: origin.split(',').any(|o| o.ends_with("-security")),
            ..Default::default()
        });
    }
    out
}

/// The kept-back and phased sections of `apt-get -s upgrade` (apt 2.x and 3.x wording).
fn parse_deferred(text: &str) -> (HashSet<String>, HashSet<String>) {
    let (mut kept, mut phased) = (HashSet::new(), HashSet::new());
    let mut cur = 0;
    for l in text.lines() {
        if !l.starts_with(' ') {
            let low = l.to_ascii_lowercase();
            cur = if low.contains("phasing") {
                2
            } else if low.contains("kept back") || low.contains("held back") || low.starts_with("not upgrading") {
                1
            } else {
                0
            };
            continue;
        }
        let set = match cur {
            1 => &mut kept,
            2 => &mut phased,
            _ => continue,
        };
        set.extend(l.split_whitespace().filter(|w| validate::deb_package(w)).map(String::from));
    }
    (kept, phased)
}

/// `Remv name [version]` lines of `apt-get -s autoremove`.
fn parse_removals(text: &str) -> Vec<String> {
    text.lines().filter_map(|l| l.strip_prefix("Remv ")?.split_whitespace().next().map(String::from)).collect()
}

/// /var/log/apt/history.log, newest first.
fn parse_history(text: &str, keep: usize) -> Vec<AptHistory> {
    let names = |v: &str| -> Vec<String> {
        // "libssl3t64:amd64 (3.0.13-0ubuntu3.4, 3.0.13-0ubuntu3.5), tzdata:all (2024a, 2024b)"
        v.split("), ").filter_map(|p| p.split(" (").next()).map(|n| n.split(':').next().unwrap_or(n).trim().to_string()).filter(|n| !n.is_empty()).collect()
    };
    let mut out = vec![];
    for block in text.split("\n\n") {
        let mut h = AptHistory::default();
        for l in block.lines() {
            let Some((k, v)) = l.split_once(": ") else { continue };
            match k {
                "Start-Date" => h.date = v.trim().to_string(),
                "Commandline" => {
                    let mut w = v.split_whitespace();
                    let prog = w.next().unwrap_or("").rsplit('/').next().unwrap_or("");
                    // Drop -o/-y noise, keep the verb and package names.
                    let mut rest = vec![];
                    let mut skip = false;
                    for a in w {
                        if skip {
                            skip = false;
                        } else if a == "-o" {
                            skip = true;
                        } else if !a.starts_with('-') {
                            rest.push(a);
                        }
                    }
                    h.command = std::iter::once(prog).chain(rest).collect::<Vec<_>>().join(" ");
                }
                "Requested-By" => h.user = v.split(" (").next().map(String::from),
                "Upgrade" => h.upgraded = names(v),
                "Install" => h.installed = names(v),
                "Remove" | "Purge" => h.removed.extend(names(v)),
                "Error" => h.error = Some(v.trim().to_string()),
                _ => {}
            }
        }
        if !h.date.is_empty() {
            out.push(h);
        }
    }
    out.reverse();
    out.truncate(keep);
    out
}

/// The job log: `## title`, output (its last lines, as plain text), and `__sm_exit=N` once it's done.
fn parse_log(text: &str) -> (String, Vec<String>, Option<i32>) {
    let mut title = String::new();
    let mut lines = vec![];
    let mut exit = None;
    for l in joblog::plain(text) {
        if let Some(t) = l.strip_prefix(TITLE_MARK).filter(|_| title.is_empty()) {
            title = t.to_string();
        } else if let Some(c) = l.strip_prefix(EXIT_MARK) {
            exit = c.trim().parse().ok();
        } else {
            lines.push(l);
        }
    }
    let n = lines.len();
    lines.drain(..n.saturating_sub(joblog::TAIL));
    (title, lines, exit)
}

// ---------------- Reading ----------------

pub async fn overview(st: &'static State) -> SoftwareOverview {
    let job = st.job.lock().unwrap().clone();
    if let Some(m) = &st.mock {
        let mut o = m.lock().unwrap().overview();
        o.job = job;
        return o;
    }
    let os = std::fs::read_to_string("/etc/os-release")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string()))
        .unwrap_or_else(|| "Linux".into());
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_string();
    let reboot = Path::new("/run/reboot-required").exists().then(|| {
        let mut pkgs: Vec<String> = std::fs::read_to_string("/run/reboot-required.pkgs").unwrap_or_default().lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        pkgs.dedup();
        let mut seen = HashSet::new();
        pkgs.retain(|p| seen.insert(p.clone()));
        RebootRequired { packages: pkgs, since: mtime("/run/reboot-required") }
    });
    let apt = apt_status(st).await;
    SoftwareOverview { os, kernel, apt, reboot, job }
}

async fn apt_status(st: &'static State) -> AptStatus {
    let stamp = (mtime("/var/lib/apt/lists"), mtime("/var/lib/dpkg/status"), mtime(STAMP));
    let cache = {
        let mut c = st.apt.lock().await;
        match c.as_ref() {
            Some((s, a)) if *s == stamp => a.clone(),
            _ => {
                let a = match apt_compute().await {
                    Ok(a) => a,
                    Err(e) => AptCache { error: Some(format!("{e:#}")), ..Default::default() },
                };
                *c = Some((stamp, a.clone()));
                a
            }
        }
    };
    let dump = output("/usr/bin/apt-config", &["dump"], 10).await.unwrap_or_default();
    let enabled = dump.lines().find_map(|l| l.strip_prefix("APT::Periodic::Unattended-Upgrade ")).is_some_and(|v| {
        let v = v.trim().trim_end_matches(';').trim_matches('"');
        !v.is_empty() && v != "0"
    });
    AptStatus {
        last_refresh: stamp.2,
        upgrades: cache.upgrades,
        autoremove: cache.autoremove,
        unattended: UnattendedUpgrades {
            installed: Path::new("/usr/bin/unattended-upgrade").exists(),
            enabled,
            last_run: mtime("/var/log/unattended-upgrades/unattended-upgrades.log"),
        },
        history: parse_history(&std::fs::read_to_string("/var/log/apt/history.log").unwrap_or_default(), 12),
        error: cache.error,
    }
}

async fn apt_compute() -> Result<AptCache> {
    let upg_args = ["-s", "-o", "Debug::NoLocking=1", "upgrade", "--with-new-pkgs"];
    let auto_args = ["-s", "-o", "Debug::NoLocking=1", "autoremove"];
    let (native, list, held, upg, auto) = tokio::join!(
        output("/usr/bin/dpkg", &["--print-architecture"], 10),
        output("/usr/bin/apt", &["list", "--upgradable"], 60),
        output("/usr/bin/apt-mark", &["showhold"], 10),
        output("/usr/bin/apt-get", &upg_args, 60),
        output("/usr/bin/apt-get", &auto_args, 60),
    );
    let native = native.unwrap_or_default().trim().to_string();
    let mut upgrades = parse_upgradable(&list?, &native);
    let held: HashSet<String> = held.unwrap_or_default().lines().map(|l| l.trim().to_string()).collect();
    let (kept, phased) = parse_deferred(&upg.unwrap_or_default());
    for u in &mut upgrades {
        let base = u.name.split(':').next().unwrap_or("").to_string();
        u.held = held.contains(&u.name) || held.contains(&base);
        if !u.held {
            u.deferred = if phased.contains(&u.name) || phased.contains(&base) {
                Some("phased rollout".into())
            } else if kept.contains(&u.name) || kept.contains(&base) {
                Some("kept back".into())
            } else {
                None
            };
        }
    }
    upgrades.sort_by(|a, b| b.security.cmp(&a.security).then(a.name.cmp(&b.name)));
    Ok(AptCache { upgrades, autoremove: parse_removals(&auto.unwrap_or_default()), error: None })
}

// ---------------- Jobs ----------------

/// Whether the job's unit runs: `None` when systemd can't say. While systemd re-executes
/// itself (its own package's trigger does this mid-upgrade) systemctl fails for a moment
/// even for running units, and that must not read as "the job is gone".
pub(crate) async fn unit_state(unit: &str) -> Option<bool> {
    let o = Command::new("/usr/bin/systemctl").args(["show", "--property=ActiveState", "--value", unit]).output().await.ok()?;
    if !o.status.success() {
        return None;
    }
    active_state(&String::from_utf8_lossy(&o.stdout))
}

fn active_state(s: &str) -> Option<bool> {
    match s.trim() {
        "active" | "activating" | "deactivating" | "reloading" | "refreshing" => Some(true),
        "inactive" | "failed" => Some(false),
        _ => None,
    }
}

/// How many checks in a row must find the unit stopped (and no exit code in its log)
/// before the job counts as stopped.
const GONE_CHECKS: u32 = 4;

fn claim(st: &State, title: &str) -> Result<()> {
    let mut j = st.job.lock().unwrap();
    if j.as_ref().is_some_and(|j| j.running) {
        bail!("another software job is still running");
    }
    *j = Some(SoftwareJob { title: title.into(), running: true, ok: None, started: now(), log: vec![] });
    Ok(())
}

fn finish(st: &State, ok: bool, note: Option<&str>) {
    if let Some(j) = st.job.lock().unwrap().as_mut() {
        j.running = false;
        j.ok = Some(ok);
        if let Some(n) = note {
            j.log.push(n.into());
        }
    }
}

/// Run `cmds` one after another (stopping at the first failure) as the sm-software unit.
pub(crate) async fn start(st: &'static State, title: &str, cmds: Vec<Vec<String>>) -> Result<String> {
    if st.mock.is_none() {
        match unit_state(UNIT).await {
            Some(false) => {}
            Some(true) => bail!("another software job is still running"),
            None => bail!("systemd isn't answering right now; try again in a moment"),
        }
    }
    claim(st, title)?;
    if let Some(m) = &st.mock {
        *st.mock_log.lock().unwrap() = format!("{TITLE_MARK}{title}\n");
        mock_run(st, m, cmds);
        return Ok(format!("{title}…"));
    }
    // The last job's log: nobody may take it for this one's.
    let _ = std::fs::remove_file(&st.log);
    let mut args = vec![
        format!("--unit={UNIT}"),
        "--collect".into(),
        "--quiet".into(),
        "--description=Server Manager software update".into(),
        "--property=Type=exec".into(),
        format!("--property=StandardOutput=truncate:{}", st.log.display()),
        "--property=StandardError=inherit".into(),
    ];
    args.extend(ENV.iter().map(|(k, v)| format!("--setenv={k}={v}")));
    args.push("--".into());
    args.extend(joblog::wrap(&format!("{TITLE_MARK}{title}"), EXIT_MARK));
    args.extend(["/bin/sh".into(), "-c".into(), script(&cmds)]);
    let out = Command::new("/usr/bin/systemd-run").args(&args).output().await?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr).trim().to_string();
        finish(st, false, Some(&e));
        bail!("couldn't start the job: {e}");
    }
    watch(st);
    Ok(format!("{title}…"))
}

/// `sh -c` body: each command echoed (in the accent colour) then run, stopping at the first
/// failure.
fn script(cmds: &[Vec<String>]) -> String {
    let q = crate::docker::quote;
    let line = |c: &[String]| c.iter().map(|a| q(a)).collect::<Vec<_>>().join(" ");
    cmds.iter()
        .map(|c| {
            let mut shown = vec![];
            let mut skip = false;
            for a in c {
                if skip {
                    skip = false;
                } else if a == "-o" {
                    skip = true;
                } else if a != "-y" {
                    shown.push(a.clone());
                }
            }
            format!("printf '\\033[38;2;115;191;255m%s\\033[0m\\n' {} && {}", q(&format!("$ {}", shown.join(" "))), line(c))
        })
        .collect::<Vec<_>>()
        .join(" && ")
}

/// Follow the job's log file until it reports its exit code (or the unit is gone).
fn watch(st: &'static State) {
    tokio::spawn(async move {
        let mut gone = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(800)).await;
            let read = || parse_log(&String::from_utf8_lossy(&std::fs::read(&st.log).unwrap_or_default()));
            let (title, mut lines, mut exit) = read();
            if exit.is_none() {
                // Stopped only when systemd says so several times running; "can't say" doesn't count.
                gone = match unit_state(UNIT).await {
                    Some(false) => gone + 1,
                    Some(true) => 0,
                    None => gone,
                };
                if gone >= GONE_CHECKS {
                    (_, lines, exit) = read();
                    if exit.is_none() {
                        set_log(st, &title, lines);
                        finish(st, false, Some("The job stopped before it finished."));
                        return;
                    }
                }
            }
            set_log(st, &title, lines);
            if let Some(code) = exit {
                finish(st, code == 0, (code != 0).then_some(&*format!("Failed (exit code {code}).")));
                return;
            }
        }
    });
}

fn set_log(st: &State, title: &str, lines: Vec<String>) {
    if let Some(j) = st.job.lock().unwrap().as_mut() {
        if !title.is_empty() {
            j.title = title.into();
        }
        j.log = lines;
    }
}

/// At agent start: pick up a job that is still running, or show how the last one ended.
pub async fn adopt(st: &'static State) {
    if st.mock.is_some() {
        return;
    }
    if !st.log.exists() {
        return;
    }
    // Ask systemd first, then read the log: a job that has stopped has its whole log
    // written. The other way round, a job that ends in between (the self-update's last
    // step runs while this agent starts) reads as stopped with no exit code: failed.
    // Can't tell yet (systemd busy): follow it, the watcher decides.
    let running = unit_state(UNIT).await != Some(false);
    let Ok(raw) = std::fs::read(&st.log) else { return };
    let (title, log, exit) = parse_log(&String::from_utf8_lossy(&raw));
    *st.job.lock().unwrap() = Some(SoftwareJob {
        title: if title.is_empty() { "Software update".into() } else { title },
        running,
        ok: if running { None } else { Some(exit == Some(0)) },
        started: mtime(&st.log).unwrap_or(0),
        log,
    });
    if running {
        watch(st);
    }
}

/// Where its output is, for a page to follow.
pub fn output_source(st: &'static State) -> joblog::Source {
    let input = match &st.mock {
        Some(_) => joblog::Input::Text(Box::new(|| Some(st.mock_log.lock().unwrap().clone()))),
        None => joblog::Input::File(st.log.clone(), UNIT.into()),
    };
    joblog::Source { input, title: TITLE_MARK, exit: EXIT_MARK }
}

/// The current (or last) software job.
pub fn job(st: &State) -> Option<SoftwareJob> {
    st.job.lock().unwrap().clone()
}

pub(crate) fn apt_get(args: &[&str]) -> Vec<String> {
    std::iter::once("apt-get").chain(APT_OPTS.iter().copied()).chain(args.iter().copied()).map(String::from).collect()
}

pub async fn refresh(st: &'static State) -> Result<String> {
    start(
        st,
        "Checking for updates",
        vec![
            apt_get(&["update"]),
            vec!["mkdir".into(), "-p".into(), "/var/lib/apt/periodic".into()],
            vec!["touch".into(), STAMP.into()],
        ],
    )
    .await
}

pub async fn upgrade(st: &'static State, packages: Vec<String>) -> Result<String> {
    if let Some(bad) = packages.iter().find(|p| !validate::deb_package(p)) {
        bail!("invalid package name {bad:?}");
    }
    if packages.is_empty() {
        start(st, "Installing all updates", vec![apt_get(&["upgrade", "--with-new-pkgs"])]).await
    } else {
        let mut args = vec!["install", "--only-upgrade"];
        args.extend(packages.iter().map(String::as_str));
        let n = packages.len();
        start(st, &format!("Installing {n} update{}", if n == 1 { "" } else { "s" }), vec![apt_get(&args)]).await
    }
}

pub async fn autoremove(st: &'static State) -> Result<String> {
    start(st, "Removing unused packages", vec![apt_get(&["autoremove"])]).await
}

pub async fn reboot(st: &'static State) -> Result<String> {
    if st.job.lock().unwrap().as_ref().is_some_and(|j| j.running) {
        bail!("wait for the running software job to finish first");
    }
    if st.mock.is_some() {
        return Ok("Mock mode: the server would reboot now".into());
    }
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let _ = Command::new("/usr/bin/systemctl").arg("reboot").status().await;
    });
    Ok("Rebooting in a few seconds".into())
}

// ---------------- Mock ----------------

pub struct Mock {
    upgrades: Vec<AptUpgrade>,
    autoremove: Vec<String>,
    reboot: Option<RebootRequired>,
    last_refresh: i64,
    history: Vec<AptHistory>,
}

impl Mock {
    fn new() -> Self {
        let up = |name: &str, from: &str, to: &str, sec: bool| AptUpgrade {
            name: name.into(),
            from: from.into(),
            to: to.into(),
            origin: if sec { "resolute-updates, resolute-security".into() } else { "resolute-updates".into() },
            security: sec,
            ..Default::default()
        };
        let mut upgrades = vec![
            up("linux-generic", "7.0.0-14.14", "7.0.0-15.15", true),
            up("linux-image-generic", "7.0.0-14.14", "7.0.0-15.15", true),
            up("openssl", "3.5.3-1ubuntu2", "3.5.3-1ubuntu2.1", true),
            up("libssl3t64", "3.5.3-1ubuntu2", "3.5.3-1ubuntu2.1", true),
            up("samba", "2:4.22.3+dfsg-4ubuntu2", "2:4.22.3+dfsg-4ubuntu2.1", false),
            up("samba-common-bin", "2:4.22.3+dfsg-4ubuntu2", "2:4.22.3+dfsg-4ubuntu2.1", false),
            up("docker.io", "28.5.1-0ubuntu1", "28.5.1-0ubuntu1.1", false),
            up("tzdata", "2025b-1ubuntu1", "2025c-0ubuntu0.26.04", false),
            up("python3-cryptography", "44.0.3-1", "44.0.3-1ubuntu0.1", false),
            up("ubuntu-drivers-common", "1:0.10.2", "1:0.10.3", false),
            up("mdadm", "4.4-11ubuntu1", "4.4-11ubuntu1.1", false),
        ];
        upgrades[8].deferred = Some("phased rollout".into());
        upgrades[9].deferred = Some("kept back".into());
        upgrades[10].held = true;
        let h = |date: &str, command: &str, user: Option<&str>, upgraded: &[&str], installed: &[&str]| AptHistory {
            date: date.into(),
            command: command.into(),
            user: user.map(String::from),
            upgraded: upgraded.iter().map(|s| s.to_string()).collect(),
            installed: installed.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        Mock {
            upgrades,
            autoremove: vec!["linux-image-7.0.0-12-generic".into(), "linux-modules-7.0.0-12-generic".into(), "libllvm19".into()],
            reboot: None,
            last_refresh: now() - 9 * 3600,
            history: vec![
                h("2026-11-29  06:31:12", "unattended-upgrade", None, &["libxml2", "libxml2-utils"], &[]),
                h("2026-11-27  21:14:40", "apt-get install docker.io docker-compose-v2", Some("admin"), &[], &["docker.io", "docker-compose-v2", "containerd", "runc"]),
                h("2026-11-25  06:12:03", "unattended-upgrade", None, &["libc6", "libc-bin", "locales"], &[]),
            ],
        }
    }

    fn overview(&self) -> SoftwareOverview {
        SoftwareOverview {
            os: "Ubuntu 26.04 LTS".into(),
            kernel: "7.0.0-14-generic".into(),
            apt: AptStatus {
                last_refresh: Some(self.last_refresh),
                upgrades: self.upgrades.clone(),
                autoremove: self.autoremove.clone(),
                unattended: UnattendedUpgrades { installed: true, enabled: true, last_run: Some(now() - 5 * 3600) },
                history: self.history.clone(),
                error: None,
            },
            reboot: self.reboot.clone(),
            job: None,
        }
    }
}

/// Play the job out with fake output and apply its effect to the mock state.
fn mock_run(st: &'static State, m: &'static Mutex<Mock>, cmds: Vec<Vec<String>>) {
    tokio::spawn(async move {
        let push = |l: String| *st.mock_log.lock().unwrap() += &l;
        for c in &cmds {
            let words: Vec<&str> = c.iter().map(String::as_str).filter(|a| !a.starts_with('-') && !a.contains("::")).collect();
            push(format!("\x1b[38;2;115;191;255m$ {}\x1b[0m\r\n", words.join(" ")));
            tokio::time::sleep(Duration::from_millis(500)).await;
            let verb = words.get(1).copied().unwrap_or("");
            let args: Vec<String> = words.iter().skip(2).map(|s| s.to_string()).collect();
            let lines: Vec<String> = match (words[0], verb) {
                ("apt-get", "update") => vec!["Hit:1 http://archive.ubuntu.com/ubuntu resolute InRelease".into(), "Get:2 http://security.ubuntu.com/ubuntu resolute-security InRelease [126 kB]".into(), "Get:3 http://archive.ubuntu.com/ubuntu resolute-updates InRelease [126 kB]".into(), "Fetched 1,204 kB in 2s (602 kB/s)".into(), "Reading package lists...".into()],
                ("apt-get", "upgrade" | "install") => {
                    let mm = m.lock().unwrap();
                    let pick: Vec<&AptUpgrade> = mm.upgrades.iter().filter(|u| if verb == "upgrade" { !u.held && u.deferred.is_none() } else { args.contains(&u.name) }).collect();
                    let mut v = vec!["Reading package lists...".to_string(), "Building dependency tree...".into(), format!("{} upgraded, 0 newly installed, 0 to remove and {} not upgraded.", pick.len(), mm.upgrades.len() - pick.len())];
                    v.extend(pick.iter().map(|u| format!("Unpacking {} ({}) over ({}) ...", u.name, u.to, u.from)));
                    v.extend(pick.iter().map(|u| format!("Setting up {} ({}) ...", u.name, u.to)));
                    v
                }
                ("apt-get", "autoremove") => m.lock().unwrap().autoremove.iter().map(|p| format!("Removing {p} ...")).collect(),
                _ => vec![],
            };
            let n = lines.len();
            for (i, l) in lines.into_iter().enumerate() {
                // A redrawn line, as apt's own progress.
                for p in (0..=100).step_by(20) {
                    push(format!("\r\x1b[42;30mProgress: [{:3}%]\x1b[0m", (i * 100 + p) / n));
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
                push(format!("\r\x1b[K{l}\r\n"));
            }
            let mut mm = m.lock().unwrap();
            match (words[0], verb) {
                ("apt-get", "update") => mm.last_refresh = now(),
                ("apt-get", "upgrade" | "install") => {
                    let take = |u: &AptUpgrade| if verb == "upgrade" { !u.held && u.deferred.is_none() } else { args.contains(&u.name) };
                    if mm.upgrades.iter().any(|u| take(u) && u.name.starts_with("linux-")) || mm.upgrades.iter().any(|u| take(u) && u.name == "libssl3t64") {
                        let mut pkgs = mm.reboot.take().map(|r| r.packages).unwrap_or_default();
                        pkgs.extend(mm.upgrades.iter().filter(|u| take(u) && (u.name.starts_with("linux-image") || u.name == "libssl3t64")).map(|u| u.name.clone()));
                        mm.reboot = Some(RebootRequired { packages: pkgs, since: Some(now()) });
                    }
                    let done: Vec<String> = mm.upgrades.iter().filter(|u| take(u)).map(|u| u.name.clone()).collect();
                    mm.upgrades.retain(|u| !take(u));
                    mm.history.insert(0, AptHistory { date: "just now".into(), command: format!("apt-get {verb}"), user: Some("admin".into()), upgraded: done, ..Default::default() });
                }
                ("apt-get", "autoremove") => mm.autoremove.clear(),
                _ => {}
            }
        }
        push(format!("{EXIT_MARK}0\n"));
        set_log(st, "", parse_log(&st.mock_log.lock().unwrap()).1);
        finish(st, true, None);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_states() {
        assert_eq!(active_state("active\n"), Some(true));
        assert_eq!(active_state("deactivating"), Some(true));
        assert_eq!(active_state("inactive\n"), Some(false));
        assert_eq!(active_state("failed"), Some(false));
        assert_eq!(active_state(""), None);
    }

    #[test]
    fn parses_apt_output() {
        let list = "Listing...\nbash/noble-updates,noble-security 5.2.21-2ubuntu4.1 amd64 [upgradable from: 5.2.21-2ubuntu4]\ntzdata/noble-updates 2024b-0ubuntu0.24.04 all [upgradable from: 2024a-3ubuntu1.1]\nlibc6/noble-updates 2.39-0ubuntu8.4 i386 [upgradable from: 2.39-0ubuntu8.3]\n";
        let u = parse_upgradable(list, "amd64");
        assert_eq!(u.len(), 3);
        assert_eq!((u[0].name.as_str(), u[0].from.as_str(), u[0].to.as_str(), u[0].security), ("bash", "5.2.21-2ubuntu4", "5.2.21-2ubuntu4.1", true));
        assert_eq!(u[0].origin, "noble-updates, noble-security");
        assert!(!u[1].security);
        assert_eq!(u[2].name, "libc6:i386");

        let apt2 = "Reading package lists...\nCalculating upgrade...\nThe following packages have been kept back:\n  ubuntu-drivers-common\nThe following upgrades have been deferred due to phasing:\n  python3-cryptography libfoo1\nThe following packages will be upgraded:\n  bash tzdata\n2 upgraded, 0 newly installed\nInst bash [5.2] (5.3 Ubuntu:24.04/noble-updates [amd64])\n";
        let (k, p) = parse_deferred(apt2);
        assert!(k.contains("ubuntu-drivers-common") && k.len() == 1);
        assert!(p.contains("python3-cryptography") && p.contains("libfoo1") && p.len() == 2);
        let apt3 = "Not upgrading yet due to phasing:\n  python3-cryptography\n\nNot upgrading:\n  ubuntu-drivers-common\n\nSummary:\n  Upgrading: 2, Installing: 0, Removing: 0, Not Upgrading: 2\n";
        let (k, p) = parse_deferred(apt3);
        assert_eq!((k.len(), p.len()), (1, 1));
        assert!(k.contains("ubuntu-drivers-common") && p.contains("python3-cryptography"));

        assert_eq!(parse_removals("NOTE: simulation\nRemv linux-image-6.8.0-45-generic [6.8.0-45.45]\nRemv libllvm17t64 [1:17.0.6-9ubuntu1]\n"), vec!["linux-image-6.8.0-45-generic", "libllvm17t64"]);
    }

    #[test]
    fn parses_history() {
        let log = "\nStart-Date: 2026-11-20  06:25:31\nCommandline: /usr/bin/unattended-upgrade\nUpgrade: libssl3t64:amd64 (3.0.13-0ubuntu3.4, 3.0.13-0ubuntu3.5), tzdata:all (2024a, 2024b)\nEnd-Date: 2026-11-20  06:25:40\n\nStart-Date: 2026-11-21  10:00:00\nCommandline: apt-get -y -o DPkg::Lock::Timeout=600 install --only-upgrade bash\nRequested-By: admin (1000)\nInstall: libnew1:amd64 (1.0, automatic)\nUpgrade: bash:amd64 (5.2, 5.3)\nEnd-Date: 2026-11-21  10:00:05\n";
        let h = parse_history(log, 10);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].command, "apt-get install bash");
        assert_eq!(h[0].user.as_deref(), Some("admin"));
        assert_eq!(h[0].installed, vec!["libnew1"]);
        assert_eq!(h[1].command, "unattended-upgrade");
        assert_eq!(h[1].upgraded, vec!["libssl3t64", "tzdata"]);
    }

    #[test]
    fn job_script() {
        let s = script(&[apt_get(&["install", "--only-upgrade", "g++-14"]), vec!["touch".into(), STAMP.into()]]);
        assert!(s.contains("'$ apt-get install --only-upgrade g++-14' && apt-get -y -o DPkg::Lock::Timeout=600"));
        // Valid shell, and the exit code of a failing step comes through.
        let ok = std::process::Command::new("/bin/sh").args(["-n", "-c", &s]).status().unwrap();
        assert!(ok.success());
        let out = std::process::Command::new("/bin/sh").args(["-c", &script(&[vec!["true".into()], vec!["sh".into(), "-c".into(), "exit 3".into()], vec!["echo".into(), "never".into()]])]).output().unwrap();
        let (_, log, _) = parse_log(&String::from_utf8_lossy(&out.stdout));
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(log, vec!["$ true", "$ sh -c exit 3"]);
    }

    #[test]
    fn parses_log() {
        let (t, l, e) = parse_log("## Installing all updates\n$ apt-get upgrade\nprogress 10%\rprogress 100%\n__sm_exit=0\n");
        assert_eq!((t.as_str(), e), ("Installing all updates", Some(0)));
        assert_eq!(l, vec!["$ apt-get upgrade", "progress 100%"]);
        assert_eq!(parse_log("## x\nstill going\n").2, None);
    }
}
