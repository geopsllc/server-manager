//! Physical disks and SMART health.
//!
//! - Discovery from sysfs (no root needed, but it's here next to SMART).
//! - SMART via `smartctl --json --all --nocheck=standby`: disks that are asleep
//!   are never woken up; their last known data is kept and marked `standby`.
//! - Results are cached and refreshed every 15 minutes (or on demand, at most
//!   every 30 s), so page loads never run smartctl.
//! - Key counters are stored hourly in /var/lib/server-manager/smart-history.json
//!   (90 days) for trend charts and "rising since" warnings.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use proto::{Disk, Health, Issue, RunningTest, SelfTest, Smart, SmartAttribute, SmartSample, SmartTestKind};
use serde_json::Value;
use tokio::process::Command;
use tracing::{info, warn};

const SMARTCTL: &str = "/usr/sbin/smartctl";
pub const REFRESH_EVERY: Duration = Duration::from_secs(15 * 60);
const MIN_MANUAL_REFRESH: Duration = Duration::from_secs(30);
const SAMPLE_EVERY_MS: u64 = 3600 * 1000;
const HISTORY_MAX: usize = 24 * 90;
const TREND_WINDOW_MS: u64 = 30 * 24 * 3600 * 1000;

/// What sysfs tells us about a disk before SMART.
#[derive(Debug, Clone)]
pub struct Discovered {
    pub name: String,
    pub size_bytes: u64,
    pub rotational: bool,
    pub transport: String,
    pub model: String,
    pub arrays: Vec<String>,
}

/// Parsed smartctl output.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    pub model: Option<String>,
    pub serial: Option<String>,
    pub protocol: Option<String>,
    pub rotation_rpm: Option<u64>,
    pub smart: Smart,
}

pub enum SmartResult {
    Read(Reading),
    Standby,
    Unavailable(String),
}

struct State {
    disks: Vec<Disk>,
    last_refresh: Option<Instant>,
    /// Last good SMART read per disk name, reused while a disk sleeps.
    last_reading: HashMap<String, Reading>,
    /// History per disk key (serial, or name when there is none).
    history: HashMap<String, Vec<SmartSample>>,
    history_dirty: bool,
    /// Mock mode: simulated running self-tests (disk → kind, start).
    mock_tests: HashMap<String, (SmartTestKind, Instant)>,
}

pub struct Monitor {
    mock: bool,
    history_path: Option<PathBuf>,
    state: Mutex<State>,
    refreshing: tokio::sync::Mutex<()>,
}

impl Monitor {
    pub fn new(mock: bool, state_dir: Option<&Path>) -> Self {
        let history_path = state_dir.map(|d| d.join("smart-history.json"));
        let history = if mock {
            crate::mock::disk_history()
        } else {
            history_path
                .as_ref()
                .and_then(|p| std::fs::read(p).ok())
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default()
        };
        Self {
            mock,
            history_path,
            state: Mutex::new(State {
                disks: vec![],
                last_refresh: None,
                last_reading: HashMap::new(),
                history,
                history_dirty: false,
                mock_tests: HashMap::new(),
            }),
            refreshing: tokio::sync::Mutex::new(()),
        }
    }

    pub async fn list(&self, refresh: bool) -> Result<Vec<Disk>> {
        let stale = {
            let st = self.state.lock().unwrap();
            match st.last_refresh {
                None => true,
                Some(t) => refresh && t.elapsed() >= MIN_MANUAL_REFRESH,
            }
        };
        if stale {
            self.refresh().await?;
        }
        Ok(self.state.lock().unwrap().disks.clone())
    }

    pub fn history(&self, disk: &str) -> Vec<SmartSample> {
        let st = self.state.lock().unwrap();
        let Some(d) = st.disks.iter().find(|d| d.name == disk) else { return vec![] };
        st.history.get(&history_key(d)).cloned().unwrap_or_default()
    }

    pub async fn refresh(&self) -> Result<()> {
        let _guard = self.refreshing.lock().await;
        let found = if self.mock { crate::mock::discovered_disks() } else { discover()? };
        let now = now_ms();

        let mut out = Vec::with_capacity(found.len());
        for d in found {
            let result = if self.mock {
                let tests = self.state.lock().unwrap().mock_tests.get(&d.name).copied();
                crate::mock::smart_for(&d.name, tests, now)
            } else {
                read_smart(&d.name).await
            };

            let mut st = self.state.lock().unwrap();
            let (reading, standby, unavailable) = match result {
                SmartResult::Read(r) => {
                    st.last_reading.insert(d.name.clone(), r.clone());
                    (Some(r), false, None)
                }
                SmartResult::Standby => (st.last_reading.get(&d.name).cloned(), true, None),
                SmartResult::Unavailable(why) => (None, false, Some(why)),
            };
            let mut disk = build_disk(&d, reading.as_ref(), standby);
            let key = history_key(&disk);
            if let (Some(smart), false) = (&disk.smart, standby) {
                let hist = st.history.entry(key.clone()).or_default();
                if record_sample(hist, smart, now) {
                    st.history_dirty = true;
                }
            }
            if let Some(sm) = disk.smart.as_mut() {
                sm.nvme_wear_suspect = wear_suspect(sm, disk.size_bytes);
            }
            let (health, issues) = evaluate(&disk, st.history.get(&key).map(Vec::as_slice).unwrap_or(&[]), now);
            disk.health = health;
            disk.issues = issues;
            if let Some(why) = unavailable {
                disk.issues.push(Issue { level: Health::Unknown, text: why });
            }
            out.push(disk);
        }

        let mut st = self.state.lock().unwrap();
        st.disks = out;
        st.last_refresh = Some(Instant::now());
        if st.history_dirty {
            if let Some(path) = &self.history_path {
                match save_history(path, &st.history) {
                    Ok(()) => st.history_dirty = false,
                    Err(e) => warn!("saving SMART history: {e:#}"),
                }
            }
        }
        Ok(())
    }

    pub async fn self_test(&self, disk: &str, kind: SmartTestKind) -> Result<()> {
        let known = self.state.lock().unwrap().disks.iter().any(|d| d.name == disk);
        if !known || !proto::validate::disk_name(disk) {
            bail!("unknown disk {disk}");
        }
        if self.mock {
            let mut st = self.state.lock().unwrap();
            match kind {
                SmartTestKind::Abort => drop(st.mock_tests.remove(disk)),
                k => drop(st.mock_tests.insert(disk.to_string(), (k, Instant::now()))),
            }
        } else {
            let flag = match kind {
                SmartTestKind::Short => "--test=short",
                SmartTestKind::Long => "--test=long",
                SmartTestKind::Abort => "--abort",
            };
            let out = Command::new(SMARTCTL).args([flag, &format!("/dev/{disk}")]).output().await?;
            // Bit 0: command line error, bit 2: SMART command failed.
            if out.status.code().is_none_or(|c| c & 0b101 != 0) {
                bail!("smartctl {flag} failed: {}", tail(&out.stdout));
            }
        }
        info!(%disk, ?kind, "SMART self-test");
        // Show the running test right away.
        self.state.lock().unwrap().last_refresh = None;
        self.refresh().await
    }
}

fn history_key(d: &Disk) -> String {
    if d.serial.is_empty() { format!("name:{}", d.name) } else { d.serial.clone() }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn tail(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b);
    s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string()
}

// ---------- discovery ----------

pub fn discover() -> Result<Vec<Discovered>> {
    let mut out = vec![];
    for entry in std::fs::read_dir("/sys/block")? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if !proto::validate::disk_name(&name) {
            continue;
        }
        let base = PathBuf::from("/sys/block").join(&name);
        let read = |rel: &str| std::fs::read_to_string(base.join(rel)).map(|s| s.trim().to_string()).ok();
        let size_bytes = read("size").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) * 512;
        if size_bytes == 0 {
            continue; // empty card reader slots etc.
        }
        let real = std::fs::canonicalize(&base).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let transport = if name.starts_with("nvme") {
            "nvme"
        } else if real.contains("/usb") {
            "usb"
        } else if real.contains("/virtio") {
            "virtio"
        } else {
            "unknown" // refined from smartctl's protocol
        };
        out.push(Discovered {
            model: read("device/model").unwrap_or_default(),
            rotational: read("queue/rotational").as_deref() == Some("1"),
            transport: transport.to_string(),
            arrays: arrays_of(&base, &name),
            size_bytes,
            name,
        });
    }
    out.sort_by(|a, b| natural(&a.name).cmp(&natural(&b.name)));
    Ok(out)
}

/// md arrays holding the disk itself or any of its partitions.
fn arrays_of(base: &Path, name: &str) -> Vec<String> {
    let mut dirs = vec![base.join("holders")];
    if let Ok(rd) = std::fs::read_dir(base) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(name) && n != name {
                dirs.push(e.path().join("holders"));
            }
        }
    }
    let mut out: Vec<String> = dirs
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()))
        .filter(|h| h.starts_with("md"))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Sort key so sdb < sdaa and nvme2n1 < nvme10n1.
fn natural(name: &str) -> (usize, String) {
    (name.len(), name.to_string())
}

// ---------- smartctl ----------

async fn read_smart(name: &str) -> SmartResult {
    let run = Command::new(SMARTCTL)
        .args(["--json=c", "--all", "--nocheck=standby"])
        .arg(format!("/dev/{name}"))
        .output();
    let out = match tokio::time::timeout(Duration::from_secs(60), run).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return SmartResult::Unavailable("smartmontools is not installed".into());
        }
        Ok(Err(e)) => return SmartResult::Unavailable(format!("smartctl: {e}")),
        Err(_) => return SmartResult::Unavailable("smartctl timed out".into()),
    };
    let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) else {
        return SmartResult::Unavailable(format!("smartctl: {}", tail(&out.stderr)));
    };
    if is_standby(&v) {
        return SmartResult::Standby;
    }
    let code = out.status.code().unwrap_or(1);
    // Bits 0/1: bad command line or the device could not be opened.
    if code & 0b11 != 0 && v.get("smart_status").is_none() {
        let msg = smartctl_messages(&v).unwrap_or_else(|| "SMART not available on this device".into());
        return SmartResult::Unavailable(msg);
    }
    SmartResult::Read(parse_smartctl(&v, now_ms()))
}

fn smartctl_messages(v: &Value) -> Option<String> {
    let msgs = v.pointer("/smartctl/messages")?.as_array()?;
    let text: Vec<&str> = msgs.iter().filter_map(|m| m.get("string")?.as_str()).collect();
    (!text.is_empty()).then(|| text.join("; "))
}

fn is_standby(v: &Value) -> bool {
    smartctl_messages(v).is_some_and(|m| {
        let m = m.to_ascii_uppercase();
        m.contains("STANDBY") || m.contains("SLEEP")
    })
}

fn u(v: &Value, ptr: &str) -> Option<u64> {
    v.pointer(ptr).and_then(Value::as_u64)
}

pub fn parse_smartctl(v: &Value, now: u64) -> Reading {
    let s_ = |ptr: &str| v.pointer(ptr).and_then(Value::as_str).map(|s| s.trim().to_string());
    let mut smart = Smart {
        updated_ms: now,
        passed: v.pointer("/smart_status/passed").and_then(Value::as_bool),
        temperature_c: v.pointer("/temperature/current").and_then(Value::as_i64),
        power_on_hours: u(v, "/power_on_time/hours"),
        power_cycles: u(v, "/power_cycle_count"),
        ..Default::default()
    };

    // ATA attributes.
    if let Some(table) = v.pointer("/ata_smart_attributes/table").and_then(Value::as_array) {
        for a in table {
            let id = a.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
            let raw = u(a, "/raw/value").unwrap_or(0) & 0xFFFF_FFFF;
            match id {
                5 => smart.reallocated = Some(raw),
                197 => smart.pending = Some(raw),
                198 => smart.offline_uncorrectable = Some(raw),
                199 => smart.crc_errors = Some(raw),
                _ => {}
            }
            let failed = a.get("when_failed").and_then(Value::as_str).filter(|s| !s.is_empty() && *s != "-");
            smart.attributes.push(SmartAttribute {
                id,
                name: a.get("name").and_then(Value::as_str).unwrap_or("").replace('_', " "),
                value: a.get("value").and_then(Value::as_u64).unwrap_or(0) as u32,
                worst: a.get("worst").and_then(Value::as_u64).unwrap_or(0) as u32,
                thresh: a.get("thresh").and_then(Value::as_u64).unwrap_or(0) as u32,
                raw: a.pointer("/raw/string").and_then(Value::as_str).unwrap_or("").to_string(),
                failed: failed.map(str::to_string),
            });
        }
    }

    // SAS / SCSI.
    if let Some(g) = u(v, "/scsi_grown_defect_list") {
        smart.reallocated = Some(g);
    }
    if v.get("scsi_error_counter_log").is_some() {
        let unc: u64 = ["read", "write", "verify"]
            .iter()
            .filter_map(|k| u(v, &format!("/scsi_error_counter_log/{k}/total_uncorrected_errors")))
            .sum();
        smart.offline_uncorrectable = Some(unc);
    }

    // NVMe.
    if let Some(n) = v.get("nvme_smart_health_information_log") {
        smart.nvme_percentage_used = u(n, "/percentage_used");
        smart.nvme_media_errors = u(n, "/media_errors");
        smart.nvme_available_spare = u(n, "/available_spare");
        smart.nvme_spare_threshold = u(n, "/available_spare_threshold");
        smart.nvme_critical_warning = u(n, "/critical_warning");
        smart.nvme_unsafe_shutdowns = u(n, "/unsafe_shutdowns");
        // One data unit is 1000 × 512 bytes.
        smart.nvme_data_written = u(n, "/data_units_written").map(|d| d.saturating_mul(512_000));
        smart.power_on_hours = smart.power_on_hours.or(u(n, "/power_on_hours"));
        smart.power_cycles = smart.power_cycles.or(u(n, "/power_cycles"));
        if smart.temperature_c.is_none() {
            smart.temperature_c = n.get("temperature").and_then(Value::as_i64);
        }
    }

    // Self-tests: running + log.
    if let Some(st) = v.pointer("/ata_smart_data/self_test/status") {
        let value = st.get("value").and_then(Value::as_u64).unwrap_or(0);
        if value >> 4 == 0xF {
            smart.test_running = Some(RunningTest {
                kind: "self-test".into(),
                remaining_percent: u(st, "/remaining_percent").map(|p| p as u32),
            });
        }
    }
    if let Some(op) = v.pointer("/nvme_self_test_log/current_self_test_operation") {
        if op.get("value").and_then(Value::as_u64).unwrap_or(0) != 0 {
            let done = u(v, "/nvme_self_test_log/current_self_test_completion_percent").unwrap_or(0);
            smart.test_running = Some(RunningTest {
                kind: op.get("string").and_then(Value::as_str).unwrap_or("self-test").to_lowercase(),
                remaining_percent: Some(100u64.saturating_sub(done) as u32),
            });
        }
    }
    if let Some(t) = v.pointer("/ata_smart_self_test_log/standard/table").and_then(Value::as_array) {
        smart.tests = t
            .iter()
            .take(5)
            .map(|e| SelfTest {
                kind: e.pointer("/type/string").and_then(Value::as_str).unwrap_or("").to_string(),
                status: e.pointer("/status/string").and_then(Value::as_str).unwrap_or("").to_string(),
                passed: e.pointer("/status/passed").and_then(Value::as_bool).unwrap_or(false),
                lifetime_hours: u(e, "/lifetime_hours"),
            })
            .collect();
    } else if let Some(t) = v.pointer("/nvme_self_test_log/table").and_then(Value::as_array) {
        smart.tests = t
            .iter()
            .take(5)
            .map(|e| SelfTest {
                kind: e.pointer("/self_test_code/string").and_then(Value::as_str).unwrap_or("").to_string(),
                status: e.pointer("/self_test_result/string").and_then(Value::as_str).unwrap_or("").to_string(),
                passed: u(e, "/self_test_result/value") == Some(0),
                lifetime_hours: u(e, "/power_on_hours"),
            })
            .collect();
    }

    Reading {
        model: s_("/model_name").or_else(|| s_("/scsi_model_name")),
        serial: s_("/serial_number"),
        protocol: s_("/device/protocol"),
        rotation_rpm: u(v, "/rotation_rate"),
        smart,
    }
}

fn build_disk(d: &Discovered, r: Option<&Reading>, standby: bool) -> Disk {
    let transport = match (d.transport.as_str(), r.and_then(|r| r.protocol.as_deref())) {
        ("unknown", Some("ATA")) => "sata",
        ("unknown", Some("SCSI")) => "sas",
        ("unknown", Some("NVMe")) => "nvme",
        (t, _) => t,
    };
    Disk {
        name: d.name.clone(),
        model: r.and_then(|r| r.model.clone()).filter(|m| !m.is_empty()).unwrap_or_else(|| d.model.clone()),
        serial: r.and_then(|r| r.serial.clone()).unwrap_or_default(),
        size_bytes: d.size_bytes,
        transport: transport.to_string(),
        // smartctl reports 0 rpm for SSDs; sysfs is wrong for some USB bridges.
        rotational: r.and_then(|r| r.rotation_rpm).map(|rpm| rpm > 0).unwrap_or(d.rotational),
        arrays: d.arrays.clone(),
        standby,
        health: Health::Unknown,
        issues: vec![],
        smart: r.map(|r| r.smart.clone()),
    }
}

// ---------- health ----------

/// Even cheap QLC SSDs are rated for ~200 full drive writes; a drive claiming N%
/// of its endurance used with fewer than N full drive writes behind it has a
/// broken counter (seen on Phison E18 drives: 100% after 8 drive writes).
pub fn wear_suspect(s: &Smart, size_bytes: u64) -> bool {
    match (s.nvme_percentage_used, s.nvme_data_written) {
        (Some(p), Some(w)) if p >= 50 && size_bytes > 0 => (w as f64) < (size_bytes as f64) * p as f64,
        _ => false,
    }
}

fn tb(bytes: u64) -> String {
    let t = bytes as f64 / 1e12;
    if t >= 10.0 { format!("{t:.0} TB") } else { format!("{t:.1} TB") }
}

/// Health verdict and reasons. Drives often report "PASSED" until very late, so the
/// counters that predict failure (and whether they're rising) matter more.
pub fn evaluate(disk: &Disk, history: &[SmartSample], now: u64) -> (Health, Vec<Issue>) {
    let mut issues: Vec<Issue> = vec![];
    let mut add = |level, text: String| issues.push(Issue { level, text });

    let Some(s) = &disk.smart else {
        if disk.standby {
            add(Health::Unknown, "Asleep since the server started; SMART not read yet".into());
        }
        return (Health::Unknown, issues);
    };

    if s.passed == Some(false) {
        add(Health::Bad, "Drive reports its overall SMART health check FAILED".into());
    }
    for a in &s.attributes {
        match a.failed.as_deref() {
            Some("now") => add(Health::Bad, format!("{} is below the failure threshold", a.name)),
            Some(_) => add(Health::Warn, format!("{} was below the failure threshold in the past", a.name)),
            None => {}
        }
    }

    // Baseline for "rising": the oldest sample within the trend window.
    let base = history.iter().find(|h| h.t_ms + TREND_WINDOW_MS >= now);
    let rise = |cur: Option<u64>, old: Option<u64>| -> String {
        match (cur, old, base) {
            (Some(c), Some(o), Some(b)) if c > o => {
                let days = ((now - b.t_ms) / 86_400_000).max(1);
                format!(" (+{} in the last {} day{})", c - o, days, if days == 1 { "" } else { "s" })
            }
            _ => String::new(),
        }
    };
    let rising = |cur: Option<u64>, old: Option<u64>| matches!((cur, old), (Some(c), Some(o)) if c > o);

    if let Some(n) = s.pending.filter(|n| *n > 0) {
        add(Health::Bad, format!("{n} unreadable sector{} waiting to be reallocated{}", plural(n), rise(s.pending, base.and_then(|b| b.pending))));
    }
    if let Some(n) = s.offline_uncorrectable.filter(|n| *n > 0) {
        add(Health::Bad, format!("{n} uncorrectable sector{}{}", plural(n), rise(s.offline_uncorrectable, base.and_then(|b| b.offline_uncorrectable))));
    }
    if let Some(n) = s.reallocated.filter(|n| *n > 0) {
        let grew = rising(s.reallocated, base.and_then(|b| b.reallocated));
        let level = if n >= 100 || grew { Health::Bad } else { Health::Warn };
        add(level, format!("{n} reallocated sector{}{}", plural(n), rise(s.reallocated, base.and_then(|b| b.reallocated))));
    }
    if let Some(n) = s.crc_errors.filter(|n| *n > 0) {
        // CRC errors are link errors (cable/backplane), not media; they never reset,
        // so only a rising count is worth a warning.
        let old = base.and_then(|b| b.crc_errors);
        if rising(s.crc_errors, old) || base.is_none() {
            add(Health::Warn, format!("{n} interface CRC error{}{}: check the cable or backplane", plural(n), rise(s.crc_errors, old)));
        }
    }

    if let Some(cw) = s.nvme_critical_warning.filter(|c| *c != 0) {
        let bits = [
            (0, "available spare below threshold"),
            (1, "temperature out of range"),
            (2, "reliability degraded"),
            (3, "drive is read-only"),
            (4, "volatile memory backup failed"),
        ];
        let what: Vec<&str> = bits.iter().filter(|(b, _)| cw & (1 << b) != 0).map(|(_, t)| *t).collect();
        add(Health::Bad, format!("NVMe critical warning: {}", if what.is_empty() { "unknown".into() } else { what.join(", ") }));
    }
    if let (Some(spare), Some(th)) = (s.nvme_available_spare, s.nvme_spare_threshold) {
        if th > 0 && spare <= th {
            add(Health::Bad, format!("Spare capacity {spare}% is at or below the {th}% threshold"));
        }
    }
    // Endurance is the vendor's write rating, not a failure: worn drives usually run
    // on for years. What predicts failure is spare, media errors and critical warnings.
    if let Some(p) = s.nvme_percentage_used.filter(|p| *p >= 80 && !s.nvme_wear_suspect) {
        let written = s.nvme_data_written.map(|w| format!(", {} written", tb(w))).unwrap_or_default();
        if p >= 100 {
            add(Health::Warn, format!("Rated endurance reached ({p}%{written}): keep backups and plan a replacement"));
        } else {
            add(Health::Warn, format!("{p}% of rated endurance used{written}"));
        }
    }
    if let Some(n) = s.nvme_media_errors.filter(|n| *n > 0) {
        add(Health::Warn, format!("{n} media error{}{}", plural(n), rise(s.nvme_media_errors, base.and_then(|b| b.nvme_media_errors))));
    }

    if let Some(t) = s.temperature_c {
        let (warn, bad) = if disk.rotational { (48, 55) } else { (65, 75) };
        if t >= bad {
            add(Health::Bad, format!("Running hot: {t}°C"));
        } else if t >= warn {
            add(Health::Warn, format!("Running warm: {t}°C"));
        }
    }

    if let Some(last) = s.tests.first().filter(|t| !t.passed && s.test_running.is_none()) {
        if !last.status.to_lowercase().contains("abort") && !last.status.to_lowercase().contains("interrupt") {
            add(Health::Bad, format!("Last self-test failed: {}", last.status));
        }
    }

    issues.sort_by(|a, b| b.level.cmp(&a.level));
    let health = issues.first().map(|i| i.level).filter(|l| *l > Health::Unknown).unwrap_or(Health::Ok);
    (health, issues)
}

fn plural(n: u64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

// ---------- history ----------

fn sample_of(s: &Smart, t_ms: u64) -> SmartSample {
    SmartSample {
        t_ms,
        temperature_c: s.temperature_c,
        reallocated: s.reallocated,
        pending: s.pending,
        offline_uncorrectable: s.offline_uncorrectable,
        crc_errors: s.crc_errors,
        nvme_percentage_used: s.nvme_percentage_used,
        nvme_media_errors: s.nvme_media_errors,
    }
}

/// Append a sample if the last one is an hour old or a counter changed. Returns true if appended.
fn record_sample(hist: &mut Vec<SmartSample>, s: &Smart, now: u64) -> bool {
    let new = sample_of(s, now);
    if let Some(last) = hist.last() {
        let counters = |x: &SmartSample| {
            (x.reallocated, x.pending, x.offline_uncorrectable, x.crc_errors, x.nvme_percentage_used, x.nvme_media_errors)
        };
        if now < last.t_ms + SAMPLE_EVERY_MS && counters(last) == counters(&new) {
            return false;
        }
    }
    hist.push(new);
    if hist.len() > HISTORY_MAX {
        let extra = hist.len() - HISTORY_MAX;
        hist.drain(..extra);
    }
    true
}

fn save_history(path: &Path, h: &HashMap<String, Vec<SmartSample>>) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(h)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn disk(smart: Smart, rotational: bool) -> Disk {
        Disk {
            name: "sda".into(),
            model: "X".into(),
            serial: "S1".into(),
            size_bytes: 1,
            transport: "sata".into(),
            rotational,
            arrays: vec![],
            standby: false,
            health: Health::Unknown,
            issues: vec![],
            smart: Some(smart),
        }
    }

    #[test]
    fn parses_ata() {
        let v = json!({
            "model_name": "WDC WD40EFRX", "serial_number": "WD-123", "rotation_rate": 5400,
            "device": {"protocol": "ATA"},
            "smart_status": {"passed": true},
            "temperature": {"current": 34},
            "power_on_time": {"hours": 41000},
            "ata_smart_attributes": {"table": [
                {"id": 5, "name": "Reallocated_Sector_Ct", "value": 200, "worst": 200, "thresh": 140, "when_failed": "", "raw": {"value": 8, "string": "8"}},
                {"id": 197, "name": "Current_Pending_Sector", "value": 200, "worst": 200, "thresh": 0, "when_failed": "", "raw": {"value": 0, "string": "0"}},
                {"id": 199, "name": "UDMA_CRC_Error_Count", "value": 200, "worst": 200, "thresh": 0, "when_failed": "", "raw": {"value": 3, "string": "3"}}
            ]},
            "ata_smart_data": {"self_test": {"status": {"value": 249, "string": "in progress, 90% remaining", "remaining_percent": 90}}},
            "ata_smart_self_test_log": {"standard": {"table": [
                {"type": {"string": "Short offline"}, "status": {"string": "Completed without error", "passed": true}, "lifetime_hours": 40990}
            ]}}
        });
        let r = parse_smartctl(&v, 1);
        assert_eq!(r.model.as_deref(), Some("WDC WD40EFRX"));
        assert_eq!(r.smart.reallocated, Some(8));
        assert_eq!(r.smart.pending, Some(0));
        assert_eq!(r.smart.crc_errors, Some(3));
        assert_eq!(r.smart.attributes[0].name, "Reallocated Sector Ct");
        assert_eq!(r.smart.test_running.as_ref().unwrap().remaining_percent, Some(90));
        assert!(r.smart.tests[0].passed);
    }

    #[test]
    fn parses_nvme() {
        let v = json!({
            "model_name": "Samsung SSD 990 PRO", "device": {"protocol": "NVMe"},
            "smart_status": {"passed": true},
            "nvme_smart_health_information_log": {
                "critical_warning": 0, "temperature": 41, "available_spare": 100,
                "available_spare_threshold": 10, "percentage_used": 3, "media_errors": 0,
                "power_on_hours": 5000, "unsafe_shutdowns": 12
            }
        });
        let r = parse_smartctl(&v, 1);
        assert_eq!(r.smart.temperature_c, Some(41));
        assert_eq!(r.smart.nvme_percentage_used, Some(3));
        assert_eq!(r.smart.power_on_hours, Some(5000));
        let (h, issues) = evaluate(&disk(r.smart, false), &[], 1);
        assert_eq!(h, Health::Ok, "{issues:?}");
    }

    #[test]
    fn health_rules() {
        let healthy = Smart { passed: Some(true), reallocated: Some(0), pending: Some(0), temperature_c: Some(35), ..Default::default() };
        assert_eq!(evaluate(&disk(healthy.clone(), true), &[], 1).0, Health::Ok);

        let few = Smart { reallocated: Some(8), ..healthy.clone() };
        assert_eq!(evaluate(&disk(few.clone(), true), &[], 1).0, Health::Warn);

        // Rising reallocations are bad, and the message says by how much.
        let now = 10 * 86_400_000;
        let old = SmartSample { t_ms: now - 5 * 86_400_000, reallocated: Some(2), ..Default::default() };
        let (h, issues) = evaluate(&disk(few, true), &[old], now);
        assert_eq!(h, Health::Bad);
        assert!(issues[0].text.contains("+6 in the last 5 days"), "{}", issues[0].text);

        let pending = Smart { pending: Some(1), ..healthy.clone() };
        assert_eq!(evaluate(&disk(pending, true), &[], 1).0, Health::Bad);

        let failed = Smart { passed: Some(false), ..healthy.clone() };
        assert_eq!(evaluate(&disk(failed, true), &[], 1).0, Health::Bad);

        let hot_hdd = Smart { temperature_c: Some(50), ..healthy.clone() };
        assert_eq!(evaluate(&disk(hot_hdd.clone(), true), &[], 1).0, Health::Warn);
        assert_eq!(evaluate(&disk(hot_hdd, false), &[], 1).0, Health::Ok); // fine for an SSD

        // Old, static CRC errors aren't flagged once there's history.
        let crc = Smart { crc_errors: Some(3), ..healthy };
        let same = SmartSample { t_ms: 1, crc_errors: Some(3), ..Default::default() };
        assert_eq!(evaluate(&disk(crc, true), &[same], 2).0, Health::Ok);
    }

    #[test]
    fn endurance_rules() {
        let tb = 1_000_000_000_000u64;
        let nvme = |used: u64, written: u64| Smart { passed: Some(true), nvme_percentage_used: Some(used), nvme_data_written: Some(written), nvme_available_spare: Some(100), nvme_spare_threshold: Some(5), nvme_media_errors: Some(0), nvme_critical_warning: Some(0), ..Default::default() };
        let eval = |mut s: Smart| {
            let mut d = disk(Smart::default(), false);
            d.size_bytes = tb;
            s.nvme_wear_suspect = wear_suspect(&s, d.size_bytes);
            d.smart = Some(s);
            evaluate(&d, &[], 1)
        };
        // phi's Sabrent: 100% after 8.45 TB on a 1 TB drive → counter bug, healthy.
        let (h, i) = eval(nvme(100, 8_450_000_000_000));
        assert_eq!(h, Health::Ok, "{i:?}");
        // Really worn out (700 TB written): a warning, never "failing" on its own.
        let (h, i) = eval(nvme(100, 700 * tb));
        assert_eq!(h, Health::Warn);
        assert!(i[0].text.contains("700 TB written"), "{}", i[0].text);
        assert_eq!(eval(nvme(85, 300 * tb)).0, Health::Warn);
        assert_eq!(eval(nvme(40, tb)).0, Health::Ok);
        // Real failure signs still make it bad.
        let mut low_spare = nvme(100, 700 * tb);
        low_spare.nvme_available_spare = Some(3);
        assert_eq!(eval(low_spare).0, Health::Bad);
        let mut cw = nvme(100, 8 * tb);
        cw.nvme_critical_warning = Some(4);
        assert_eq!(eval(cw).0, Health::Bad);
    }

    #[test]
    fn history_sampling() {
        let mut h = vec![];
        let s = Smart { reallocated: Some(0), ..Default::default() };
        assert!(record_sample(&mut h, &s, 0));
        assert!(!record_sample(&mut h, &s, 1000)); // too soon, nothing changed
        let s2 = Smart { reallocated: Some(1), ..Default::default() };
        assert!(record_sample(&mut h, &s2, 2000)); // counter changed
        assert!(record_sample(&mut h, &s2, 2000 + SAMPLE_EVERY_MS));
        assert_eq!(h.len(), 3);
    }
}
