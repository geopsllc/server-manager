//! Fake data for `--mock` (development on macOS / without root). Also used by tests.

use proto::{JournalLine, Unit};

pub const MDSTAT: &str = "\
Personalities : [raid1] [raid6] [raid5] [raid4] [linear] [raid0] [raid10]
md0 : active raid5 sde1[4] sdd1[2] sdc1[1] sdb1[0]
      11720655360 blocks super 1.2 level 5, 512k chunk, algorithm 2 [4/3] [UUU_]
      [========>............]  recovery = 42.7% (1668732928/3906885120) finish=199.2min speed=187340K/sec
      bitmap: 2/30 pages [8KB], 65536KB chunk

md1 : active raid1 nvme1n1p1[1] nvme0n1p1[0]
      976630464 blocks super 1.2 [2/2] [UU]
      bitmap: 1/8 pages [4KB], 65536KB chunk

md127 : inactive sdg[0](S)
      3906886488 blocks super 1.2

unused devices: <none>
";

pub fn units() -> Vec<Unit> {
    let u = |name: &str, desc: &str, active: &str, sub: &str, file: &str| Unit {
        name: name.into(),
        description: desc.into(),
        load_state: "loaded".into(),
        active_state: active.into(),
        sub_state: sub.into(),
        file_state: Some(file.into()),
        failure: None,
    };
    vec![
        u("containerd.service", "containerd container runtime", "active", "running", "enabled"),
        u("cron.service", "Regular background program processing daemon", "active", "running", "enabled"),
        u("docker.service", "Docker Application Container Engine", "active", "running", "enabled"),
        u("mdmonitor.service", "MD array monitor", "active", "running", "static"),
        u("nfs-server.service", "NFS server and services", "active", "exited", "enabled"),
        u("nmbd.service", "Samba NMB Daemon", "inactive", "dead", "disabled"),
        u("smartmontools.service", "Self Monitoring and Reporting Technology (SMART) Daemon", "active", "running", "enabled"),
        u("smbd.service", "Samba SMB Daemon", "active", "running", "enabled"),
        u("ssh.service", "OpenBSD Secure Shell server", "active", "running", "enabled"),
        u("systemd-journald.service", "Journal Service", "active", "running", "static"),
        u("systemd-networkd.service", "Network Configuration", "active", "running", "enabled"),
        u("ufw.service", "Uncomplicated firewall", "active", "exited", "enabled"),
        u("unattended-upgrades.service", "Unattended Upgrades Shutdown", "active", "running", "enabled"),
        u("backup-sync.service", "Nightly rsync to offsite", "failed", "failed", "enabled"),
        u("apt-daily.timer", "Daily apt download activities", "active", "waiting", "enabled"),
        u("fstrim.timer", "Discard unused filesystem blocks once a week", "active", "waiting", "enabled"),
    ]
}

pub fn journal(unit: Option<&str>, lines: u32) -> Vec<JournalLine> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let unit = unit.unwrap_or("backup-sync.service").to_string();
    let msgs = [
        (6, "Starting Nightly rsync to offsite..."),
        (6, "rsync: connecting to backup.example.net (port 873)"),
        (3, "rsync: failed to connect to backup.example.net: Connection timed out (110)"),
        (3, "backup-sync.service: Main process exited, code=exited, status=10/n/a"),
        (4, "backup-sync.service: Failed with result 'exit-code'."),
    ];
    msgs.iter()
        .enumerate()
        .take(lines as usize)
        .map(|(i, (p, m))| JournalLine {
            timestamp_ms: now - (msgs.len() - i) as u64 * 1500,
            unit: Some(unit.clone()),
            priority: *p,
            message: m.to_string(),
        })
        .collect()
}

// ---------- disks ----------

use std::collections::HashMap;
use std::time::Instant;

use proto::{RunningTest, SelfTest, Smart, SmartAttribute, SmartSample, SmartTestKind};

use crate::disks::{Discovered, Reading, SmartResult};

struct MockDisk {
    name: &'static str,
    model: &'static str,
    serial: &'static str,
    tb: f64,
    transport: &'static str,
    rpm: u64,
    arrays: &'static [&'static str],
    temp: i64,
    hours: u64,
    reallocated: u64,
    pending: u64,
    crc: u64,
    nvme_used: Option<u64>,
    standby: bool,
}

const DISKS: &[MockDisk] = &[
    MockDisk { name: "sda", model: "Samsung SSD 870 EVO 500GB", serial: "S6PXNM0T401234", tb: 0.5, transport: "sata", rpm: 0, arrays: &[], temp: 33, hours: 21_400, reallocated: 0, pending: 0, crc: 0, nvme_used: None, standby: false },
    MockDisk { name: "sdb", model: "WDC WD80EFZZ-68BTXN0", serial: "WD-CA1B2C3D", tb: 8.0, transport: "sata", rpm: 5400, arrays: &["md0"], temp: 36, hours: 38_900, reallocated: 0, pending: 0, crc: 0, nvme_used: None, standby: false },
    MockDisk { name: "sdc", model: "WDC WD80EFZZ-68BTXN0", serial: "WD-CA1B2C4E", tb: 8.0, transport: "sata", rpm: 5400, arrays: &["md0"], temp: 37, hours: 38_880, reallocated: 0, pending: 0, crc: 3, nvme_used: None, standby: false },
    MockDisk { name: "sdd", model: "ST8000VN004-2M2101", serial: "ZA1EXAMPLE", tb: 8.0, transport: "sata", rpm: 7200, arrays: &["md0"], temp: 42, hours: 39_210, reallocated: 24, pending: 2, crc: 0, nvme_used: None, standby: false },
    MockDisk { name: "sde", model: "WDC WD80EFPX-68C4ZN0", serial: "WD-RD9X8Y7Z", tb: 8.0, transport: "sata", rpm: 5400, arrays: &["md0"], temp: 41, hours: 120, reallocated: 0, pending: 0, crc: 0, nvme_used: None, standby: false },
    MockDisk { name: "sdf", model: "WDC WD80EFPX-68C4ZN0", serial: "WD-NEWDISK01", tb: 8.0, transport: "sata", rpm: 5400, arrays: &[], temp: 31, hours: 2, reallocated: 0, pending: 0, crc: 0, nvme_used: None, standby: false },
    MockDisk { name: "sdg", model: "ST4000VN008-2DR166", serial: "ZDH1SPARE", tb: 4.0, transport: "sata", rpm: 5900, arrays: &["md127"], temp: 0, hours: 0, reallocated: 0, pending: 0, crc: 0, nvme_used: None, standby: true },
    MockDisk { name: "sdh", model: "ST2000DM008-2FR102", serial: "ZFL0LDDISK", tb: 2.0, transport: "sata", rpm: 7200, arrays: &[], temp: 34, hours: 51_200, reallocated: 0, pending: 0, crc: 0, nvme_used: None, standby: false },
    MockDisk { name: "sdi", model: "WDC WD80EFPX-68C4ZN0", serial: "WD-NEWDISK02", tb: 8.0, transport: "sata", rpm: 5400, arrays: &[], temp: 30, hours: 1, reallocated: 0, pending: 0, crc: 0, nvme_used: None, standby: false },
    MockDisk { name: "sdj", model: "WDC WD80EFPX-68C4ZN0", serial: "WD-NEWDISK03", tb: 8.0, transport: "sata", rpm: 5400, arrays: &[], temp: 30, hours: 1, reallocated: 0, pending: 0, crc: 0, nvme_used: None, standby: false },
    MockDisk { name: "nvme0n1", model: "Samsung SSD 990 PRO 1TB", serial: "S73VNJ0W123456", tb: 1.0, transport: "nvme", rpm: 0, arrays: &["md1"], temp: 44, hours: 9_870, reallocated: 0, pending: 0, crc: 0, nvme_used: Some(3), standby: false },
    MockDisk { name: "nvme1n1", model: "WD_BLACK SN850X 1000GB", serial: "23301A800123", tb: 1.0, transport: "nvme", rpm: 0, arrays: &["md1"], temp: 47, hours: 31_020, reallocated: 0, pending: 0, crc: 0, nvme_used: Some(81), standby: false },
];

pub fn discovered_disks() -> Vec<Discovered> {
    DISKS
        .iter()
        .map(|d| Discovered {
            name: d.name.into(),
            size_bytes: (d.tb * 1e12) as u64,
            rotational: d.rpm > 0,
            transport: d.transport.into(),
            model: d.model.into(),
            arrays: d.arrays.iter().map(|s| s.to_string()).collect(),
        })
        .collect()
}

pub fn smart_for(name: &str, test: Option<(SmartTestKind, Instant)>, now: u64) -> SmartResult {
    let Some(d) = DISKS.iter().find(|d| d.name == name) else {
        return SmartResult::Unavailable("unknown disk".into());
    };
    if d.standby {
        return SmartResult::Standby;
    }
    let nvme = d.transport == "nvme";
    let mut tests = vec![SelfTest {
        kind: if nvme { "Short".into() } else { "Short offline".into() },
        status: "Completed without error".into(),
        passed: true,
        lifetime_hours: Some(d.hours.saturating_sub(160)),
    }];
    if d.name == "sdd" {
        tests.insert(0, SelfTest {
            kind: "Extended offline".into(),
            status: "Completed: read failure".into(),
            passed: false,
            lifetime_hours: Some(d.hours - 30),
        });
    }
    let mut test_running = None;
    if let Some((kind, started)) = test {
        let (secs, label) = match kind {
            SmartTestKind::Short => (120.0, if nvme { "Short" } else { "Short offline" }),
            _ => (600.0, if nvme { "Extended" } else { "Extended offline" }),
        };
        let done = started.elapsed().as_secs_f64() / secs;
        if done < 1.0 {
            test_running = Some(RunningTest { kind: label.to_lowercase(), remaining_percent: Some(((1.0 - done) * 100.0).ceil() as u32) });
        } else {
            tests.insert(0, SelfTest { kind: label.into(), status: "Completed without error".into(), passed: true, lifetime_hours: Some(d.hours) });
        }
    }

    let attr = |id: u32, name: &str, value: u32, thresh: u32, raw: u64| SmartAttribute {
        id,
        name: name.into(),
        value,
        worst: value,
        thresh,
        raw: raw.to_string(),
        failed: None,
    };
    let attributes = if nvme {
        vec![]
    } else {
        vec![
            attr(1, "Raw Read Error Rate", if d.name == "sdd" { 78 } else { 200 }, 51, 0),
            attr(3, "Spin Up Time", if d.rpm > 0 { 180 } else { 100 }, 21, 4100),
            attr(5, "Reallocated Sector Ct", if d.reallocated > 0 { 197 } else { 200 }, 140, d.reallocated),
            attr(9, "Power On Hours", 47, 0, d.hours),
            attr(12, "Power Cycle Count", 100, 0, 61),
            attr(194, "Temperature Celsius", 115, 0, d.temp as u64),
            attr(197, "Current Pending Sector", 200, 0, d.pending),
            attr(198, "Offline Uncorrectable", 200, 0, 0),
            attr(199, "UDMA CRC Error Count", 200, 0, d.crc),
        ]
    };
    let smart = Smart {
        updated_ms: now,
        passed: Some(true),
        temperature_c: Some(d.temp),
        power_on_hours: Some(d.hours),
        power_cycles: Some(61),
        reallocated: (!nvme).then_some(d.reallocated),
        pending: (!nvme).then_some(d.pending),
        offline_uncorrectable: (!nvme).then_some(0),
        crc_errors: (!nvme).then_some(d.crc),
        nvme_percentage_used: d.nvme_used,
        nvme_media_errors: nvme.then_some(0),
        nvme_available_spare: nvme.then_some(100),
        nvme_spare_threshold: nvme.then_some(10),
        nvme_critical_warning: nvme.then_some(0),
        nvme_unsafe_shutdowns: nvme.then_some(14),
        // nvme1n1 plays phi's Sabrent: "81%" after only 8.4 TB.
        nvme_data_written: d.nvme_used.map(|u| if u > 50 { 8_400_000_000_000 } else { 41_300_000_000_000 }),
        nvme_wear_suspect: false,
        attributes,
        test_running,
        tests,
    };
    SmartResult::Read(Reading {
        model: Some(d.model.into()),
        serial: Some(d.serial.into()),
        protocol: Some(if nvme { "NVMe" } else { "ATA" }.into()),
        rotation_rpm: Some(d.rpm),
        smart,
    })
}

/// 30 days of hourly samples; sdd's reallocated and pending counts climb.
pub fn disk_history() -> HashMap<String, Vec<SmartSample>> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let hours = 30 * 24u64;
    let mut out = HashMap::new();
    for d in DISKS.iter().filter(|d| !d.standby) {
        let nvme = d.transport == "nvme";
        let samples = (0..hours)
            .map(|i| {
                let t_ms = now - (hours - i) * 3_600_000;
                let frac = i as f64 / hours as f64;
                // Daily temperature wave of ±3 °C.
                let temp = d.temp + ((i as f64 / 24.0 * std::f64::consts::TAU).sin() * 3.0).round() as i64;
                let (re, pe) = if d.name == "sdd" {
                    ((8.0 + 16.0 * frac * frac) as u64, if frac > 0.85 { 2 } else if frac > 0.6 { 1 } else { 0 })
                } else {
                    (d.reallocated, d.pending)
                };
                SmartSample {
                    t_ms,
                    temperature_c: Some(temp),
                    reallocated: (!nvme).then_some(re),
                    pending: (!nvme).then_some(pe),
                    offline_uncorrectable: (!nvme).then_some(0),
                    crc_errors: (!nvme).then_some(d.crc),
                    nvme_percentage_used: d.nvme_used.map(|u| u.saturating_sub(((1.0 - frac) * 2.0) as u64)),
                    nvme_media_errors: nvme.then_some(0),
                }
            })
            .collect();
        out.insert(d.serial.to_string(), samples);
    }
    out
}

// ---------- RAID membership simulation ----------

use crate::raidops::{Events, Node};
use proto::{Disk, DiskStability, MdArray, MdMember, MdSync, MemberOp, RaidCandidate};
use std::collections::HashSet;

pub struct Rebuild {
    action: &'static str,
    started: Instant,
    from: f32,
    secs: f32,
    device: String,
    replaces: Option<String>,
}

/// Arrays that change when members are failed, removed and added from the UI.
pub struct RaidState {
    pub arrays: Vec<MdArray>,
    /// (array, device) taken out; their superblock still names the array.
    removed: Vec<(String, String)>,
    rebuild: HashMap<String, Rebuild>,
    fixed: HashSet<String>,
    /// Filesystems on arrays: md → (fstype, label, uuid, used bytes).
    fs: HashMap<String, (String, String, String, u64)>,
    /// Mounted arrays: md → mount point.
    mounted: HashMap<String, String>,
    /// Disks wiped from the UI (their mock partitions are gone).
    wiped: HashSet<String>,
    /// Members of stopped arrays: (old array, device); they keep a foreign superblock.
    orphans: Vec<(String, String)>,
}

impl RaidState {
    pub fn new() -> Self {
        let arrays = crate::mdstat::parse(MDSTAT, |_, _| None);
        let rebuild = HashMap::from([(
            "md0".to_string(),
            Rebuild { action: "recovery", started: Instant::now(), from: 42.7, secs: 90.0, device: "sde1".into(), replaces: None },
        )]);
        let fs = HashMap::from([
            ("md0".to_string(), ("ext4".to_string(), "tank".to_string(), "7d1e0b52-tank".to_string(), 7_400_000_000_000)),
            ("md1".to_string(), ("xfs".to_string(), "fast".to_string(), "c2a9f1e3-fast".to_string(), 310_000_000_000)),
        ]);
        let mounted = HashMap::from([("md0".to_string(), "/tank".to_string()), ("md1".to_string(), "/fast".to_string())]);
        let mut s = Self { arrays, removed: vec![], rebuild, fixed: HashSet::new(), fs, mounted, wiped: HashSet::new(), orphans: vec![] };
        s.tick();
        s
    }

    /// Advance simulated rebuilds.
    pub fn tick(&mut self) {
        let mut done = vec![];
        for a in self.arrays.iter_mut() {
            let Some(r) = self.rebuild.get(&a.name) else { continue };
            let pct = r.from + r.started.elapsed().as_secs_f32() / r.secs * (100.0 - r.from);
            if pct < 100.0 {
                a.sync = Some(MdSync {
                    action: r.action.into(),
                    percent: pct,
                    speed_kib_s: Some(187_000),
                    finish_minutes: Some((100.0 - pct) / (100.0 - r.from) * r.secs / 60.0),
                });
                continue;
            }
            a.sync = None;
            if r.action != "recovery" {
                done.push(a.name.clone());
                continue;
            }
            if let Some(m) = a.members.iter_mut().find(|m| m.device == r.device) {
                m.state = "in_sync".into();
            }
            match &r.replaces {
                Some(old) => {
                    if let Some(m) = a.members.iter_mut().find(|m| &m.device == old) {
                        m.state = "faulty".into();
                    }
                }
                None => a.degraded = a.degraded.saturating_sub(1),
            }
            done.push(a.name.clone());
        }
        for n in done {
            self.rebuild.remove(&n);
        }
    }

    fn size_of(&self, dev: &str) -> Option<u64> {
        let disk = proto::validate::parent_disk(dev).unwrap_or(dev);
        let d = DISKS.iter().find(|d| d.name == disk)?;
        let b = (d.tb * 1e12) as u64;
        Some(if disk == dev { b } else { b - 2 * 1024 * 1024 })
    }

    pub fn tree(&self) -> Vec<Node> {
        let member_of = |dev: &str| self.arrays.iter().find(|a| a.members.iter().any(|m| m.device == dev)).map(|a| a.name.clone());
        let raid_node = |md: String| self.md_node(&md);
        DISKS
            .iter()
            .map(|d| {
                let size = (d.tb * 1e12) as u64;
                let mut n = Node { name: d.name.into(), kind: "disk".into(), size, model: Some(d.model.into()), serial: Some(d.serial.into()), ..Default::default() };
                let devs: Vec<String> = self
                    .arrays
                    .iter()
                    .flat_map(|a| a.members.iter().map(|m| m.device.clone()))
                    .chain(self.removed.iter().map(|r| r.1.clone()))
                    .chain(self.orphans.iter().map(|r| r.1.clone()))
                    .filter(|x| proto::validate::parent_disk(x).unwrap_or(x) == d.name)
                    .collect();
                let mut parts = vec![];
                if d.name == "sda" {
                    let mp = |m: &str| Some(vec![Some(m.to_string())]);
                    parts.push(Node { name: "sda1".into(), kind: "part".into(), size: 1 << 30, fstype: Some("vfat".into()), mountpoints: mp("/boot/efi"), ..Default::default() });
                    parts.push(Node { name: "sda2".into(), kind: "part".into(), size: size - (1 << 30), fstype: Some("ext4".into()), mountpoints: mp("/"), ..Default::default() });
                } else if d.name == "sdh" && !self.wiped.contains("sdh") {
                    parts.push(Node { name: "sdh1".into(), kind: "part".into(), size, fstype: Some("ext4".into()), ..Default::default() });
                } else if d.name == "sdj" && !self.wiped.contains("sdj") && !devs.iter().any(|x| x == "sdj1") {
                    // a partition made by hand, left empty for RAID
                    parts.push(Node { name: "sdj1".into(), kind: "part".into(), size: size - (1 << 20), ..Default::default() });
                }
                for dev in devs {
                    let holder = member_of(&dev).map(|md| vec![raid_node(md)]);
                    if dev == d.name {
                        n.fstype = Some("linux_raid_member".into());
                        n.children = holder;
                    } else {
                        parts.push(Node { name: dev.clone(), kind: "part".into(), size: self.size_of(&dev).unwrap_or(0), fstype: Some("linux_raid_member".into()), children: holder, ..Default::default() });
                    }
                }
                if !parts.is_empty() {
                    n.children = Some(parts);
                }
                n
            })
            .collect()
    }

    fn md_node(&self, md: &str) -> Node {
        let a = self.arrays.iter().find(|a| a.name == md);
        // Like real lsblk: an inactive array is TYPE "md" with size 0.
        let active = a.is_some_and(|a| a.level != "unknown");
        let size = if active { a.map(|a| a.size_bytes).unwrap_or(0) } else { 0 };
        let fs = self.fs.get(md);
        let mp = self.mounted.get(md).cloned();
        Node {
            name: md.to_string(),
            kind: if active { a.map(|a| a.level.clone()).unwrap_or_default() } else { "md".into() },
            size,
            fstype: fs.map(|f| f.0.clone()),
            label: fs.map(|f| f.1.clone()),
            uuid: fs.map(|f| f.2.clone()),
            mountpoints: Some(vec![mp.clone()]),
            fssize: mp.as_ref().map(|_| size),
            fsused: mp.as_ref().and_then(|_| fs.map(|f| f.3)),
            ..Default::default()
        }
    }

    pub fn volumes(&self, fstab: &[crate::fstab::Entry]) -> Vec<proto::Volume> {
        crate::mounts::build(&self.tree(), fstab)
    }

    fn uuids(&self) -> HashMap<String, String> {
        self.removed.iter().map(|(a, d)| (d.clone(), format!("uuid-{a}"))).chain(self.orphans.iter().map(|(a, d)| (d.clone(), format!("uuid-old-{a}")))).collect()
    }

    pub fn create(&mut self, level: &str, devices: &[String], name: &str) -> anyhow::Result<String> {
        let used: Vec<String> = self.arrays.iter().map(|a| a.name.clone()).collect();
        let plan = crate::raidops::plan_create(level, devices, name, &self.tree(), &used)?;
        let n = plan.members.len() as u64;
        let member = plan.part_mib << 20;
        self.arrays.push(MdArray {
            name: plan.md.clone(),
            level: level.into(),
            state: "clean".into(),
            size_bytes: crate::raidops::capacity(level, n, member),
            raid_disks: n as u32,
            degraded: 0,
            members: plan.members.iter().enumerate().map(|(i, (_, p))| MdMember { device: p.clone(), slot: i as u32, state: "in_sync".into() }).collect(),
            sync: None,
            mismatch_cnt: Some(0),
            last_sync_action: None,
            can_grow_size: false,
        });
        for d in plan.members.iter().filter_map(|m| m.0.as_ref()) {
            self.wiped.remove(d);
        }
        self.rebuild.insert(plan.md.clone(), Rebuild { action: "resync", started: Instant::now(), from: 0.0, secs: 90.0, device: String::new(), replaces: None });
        self.tick();
        Ok(format!("Created /dev/{} ({}); it's syncing in the background and usable right away", plan.md, level.to_uppercase()))
    }

    pub fn stop(&mut self, md: &str) -> anyhow::Result<String> {
        let a = self.arrays.iter().find(|a| a.name == md).ok_or_else(|| anyhow::anyhow!("no array {md}"))?;
        crate::raidops::check_stop(a, &self.tree())?;
        let a = self.arrays.remove(self.arrays.iter().position(|a| a.name == md).unwrap());
        self.orphans.extend(a.members.into_iter().map(|m| (md.to_string(), m.device)));
        self.fs.remove(md);
        Ok(format!("Stopped /dev/{md}. Its disks keep their RAID superblocks until wiped"))
    }

    pub fn wipe(&mut self, disk: &str, confirm: &str) -> anyhow::Result<String> {
        crate::raidops::check_wipe(disk, confirm, &self.tree())?;
        self.wiped.insert(disk.to_string());
        let on = |d: &String| proto::validate::parent_disk(d).unwrap_or(d) == disk;
        self.orphans.retain(|(_, d)| !on(d));
        self.removed.retain(|(_, d)| !on(d));
        Ok(format!("{disk} wiped: no partitions or signatures left"))
    }

    pub fn grow(&mut self, md: &str, kind: proto::GrowKind) -> anyhow::Result<String> {
        let a = self.arrays.iter_mut().find(|a| a.name == md).ok_or_else(|| anyhow::anyhow!("no array {md}"))?;
        let n = crate::raidops::check_grow(a, kind)?;
        let member = a.size_bytes / match a.level.as_str() { "raid5" => (a.raid_disks - 1) as u64, "raid6" => (a.raid_disks - 2) as u64, "raid10" => (a.raid_disks / 2) as u64, _ => 1 };
        for m in a.members.iter_mut().filter(|m| m.state == "spare") {
            m.state = "in_sync".into();
        }
        a.raid_disks = n;
        a.size_bytes = crate::raidops::capacity(&a.level, n as u64, member);
        self.rebuild.insert(md.into(), Rebuild { action: "reshape", started: Instant::now(), from: 0.0, secs: 120.0, device: String::new(), replaces: None });
        self.tick();
        Ok(format!("Growing /dev/{md} to {n} disks; expand the filesystem when the reshape finishes"))
    }

    pub fn mkfs(&mut self, device: &str, fstype: &str, label: &str) -> String {
        let uuid = format!("{:08x}-{label}", device.len() * 7919 + label.len() * 104729);
        self.fs.insert(device.into(), (fstype.into(), label.into(), uuid, 0));
        format!("Created {fstype} filesystem \"{label}\" on /dev/{device}")
    }

    pub fn set_mounted(&mut self, device: &str, mountpoint: Option<&str>) {
        match mountpoint {
            Some(m) => drop(self.mounted.insert(device.into(), m.into())),
            None => drop(self.mounted.remove(device)),
        }
    }

    pub fn device_at(&self, mountpoint: &str) -> Option<String> {
        self.mounted.iter().find(|(_, m)| *m == mountpoint).map(|(d, _)| d.clone())
    }

    pub fn candidates(&self, arr: Option<&MdArray>, health: impl Fn(&str) -> Option<proto::Health>) -> Vec<RaidCandidate> {
        let info = match arr {
            Some(arr) => crate::raidops::info_from(arr, Some(format!("uuid-{}", arr.name)), |d| self.size_of(d)),
            None => Default::default(),
        };
        let uuids = self.uuids();
        crate::raidops::candidates(&info, &self.tree(), &uuids, health)
    }

    pub fn member_op(&mut self, array: &str, device: &str, op: MemberOp, with: Option<&str>, cands: &[RaidCandidate]) -> anyhow::Result<String> {
        let a = self.arrays.iter_mut().find(|a| a.name == array).ok_or_else(|| anyhow::anyhow!("no such array"))?;
        crate::raidops::check_op(a, device, op, with, cands)?;
        let next_slot = a.members.iter().map(|m| m.slot + 1).max().unwrap_or(0);
        let start = |rebuild: &mut HashMap<String, Rebuild>, dev: &str, secs: f32, replaces: Option<String>| {
            rebuild.insert(array.to_string(), Rebuild { action: "recovery", started: Instant::now(), from: 0.0, secs, device: dev.into(), replaces });
        };
        let msg = match op {
            MemberOp::Fail => {
                let m = a.members.iter_mut().find(|m| m.device == device).unwrap();
                if m.state.contains("in_sync") {
                    a.degraded += 1;
                }
                m.state = "faulty".into();
                format!("{device} marked faulty; remove it next")
            }
            MemberOp::Remove => {
                a.members.retain(|m| m.device != device);
                self.removed.push((array.into(), device.into()));
                format!("{device} removed from {array}")
            }
            MemberOp::ReAdd | MemberOp::Add => {
                self.removed.retain(|r| r.1 != device);
                let degraded = a.degraded > 0;
                a.members.push(MdMember { device: device.into(), slot: next_slot, state: if degraded { "recovering" } else { "spare" }.into() });
                let quick = op == MemberOp::ReAdd;
                if degraded {
                    start(&mut self.rebuild, device, if quick { 20.0 } else { 90.0 }, None);
                }
                match (quick, degraded) {
                    (true, _) => format!("{device} re-added: only blocks changed since it dropped out are resynced"),
                    (false, true) => format!("{device} added; rebuilding {array}"),
                    (false, false) => format!("{device} added as a spare"),
                }
            }
            MemberOp::Replace => {
                let w = with.unwrap();
                a.members.push(MdMember { device: w.into(), slot: next_slot, state: "replacement".into() });
                start(&mut self.rebuild, w, 60.0, Some(device.into()));
                format!("Copying {device} onto {w}; {device} is marked faulty when done")
            }
        };
        self.tick();
        Ok(msg)
    }

    pub fn stability(&self, disks: &[Disk]) -> Vec<DiskStability> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        disks
            .iter()
            .filter(|d| !d.arrays.is_empty())
            .map(|d| {
                let ev = match d.name.as_str() {
                    "sde" => Events { md_failures: 3, link_resets: 7, last_ms: Some(now - 2 * 86_400_000) },
                    "sdc" => Events { md_failures: 0, link_resets: 2, last_ms: Some(now - 20 * 86_400_000) },
                    _ => Events::default(),
                };
                let fixed = self.fixed.contains(&d.name);
                let (erc, ds, timeout) = match d.name.as_str() {
                    _ if d.transport != "sata" => ("n/a", None, None),
                    _ if d.standby => ("unknown", None, Some(30)),
                    "sde" if !fixed => ("disabled", None, Some(30)),
                    "sdd" => ("unsupported", None, Some(if fixed { 180 } else { 30 })),
                    _ => ("enabled", Some(70), Some(30)),
                };
                crate::raidops::assess(d, ev, erc.into(), ds, timeout)
            })
            .collect()
    }

    pub fn fix(&mut self, disk: &str) {
        self.fixed.insert(disk.to_string());
    }
}

// ---------- shares ----------

pub const SMB_CONF: &str = r#"#======================= Global Settings =======================
[global]
   workgroup = WORKGROUP
   server string = %h server (Samba, Ubuntu)
   server role = standalone server
   map to guest = bad user
   log file = /var/log/samba/log.%m
   max log size = 1000

   # macOS: Apple extensions, metadata in streams, fast Finder browsing
   vfs objects = catia fruit streams_xattr
   fruit:metadata = stream
   fruit:model = MacSamba
   fruit:posix_rename = yes
   fruit:veto_appledouble = no
   fruit:nfs_aces = no
   fruit:wipe_intentionally_left_blank_rfork = yes
   fruit:delete_empty_adfiles = yes
   ea support = yes
   server min protocol = SMB2_10

#======================= Share Definitions =======================
[homes]
   comment = Home Directories
   browseable = no
   read only = no
   create mask = 0700
   directory mask = 0700
   valid users = %S

# Movies, music and photos for the whole family
[Media]
   path = /tank/media
   comment = Family media
   writeable = yes
   valid users = @family
   force group = family
   create mask = 0664
   directory mask = 2775

[TimeMachine]
   path = /tank/timemachine
   valid users = alice
   read only = no
   fruit:time machine = yes
   fruit:time machine max size = 2T
   vfs objects = catia fruit streams_xattr

[Public]
   path = /tank/public
   guest ok = yes
   read only = yes
"#;

pub const EXPORTS: &str = "\
# /etc/exports: the access control list for filesystems which may be exported
#               to NFS clients.  See exports(5).
#
/tank/media     10.0.0.0/24(ro,sync,no_subtree_check) 10.0.0.12(rw,sync,no_subtree_check)
/tank/vm        10.0.0.20(rw,sync,no_root_squash,no_subtree_check)
";

/// Folders the mock "server" has, for the folder picker and path checks.
pub const DIRS: &[&str] = &[
    "/home", "/home/alice", "/home/bob", "/srv", "/tank", "/tank/backup", "/tank/media", "/tank/media/Movies",
    "/tank/media/Music", "/tank/media/Photos", "/tank/public", "/tank/timemachine", "/tank/vm",
];

pub const FSTAB: &str = "\
# /etc/fstab: static file system information.
#
# <file system> <mount point>   <type>  <options>       <dump>  <pass>
/dev/disk/by-uuid/5f1c-ROOT / ext4 defaults 0 1
/dev/disk/by-uuid/9A3B-EFI /boot/efi vfat defaults 0 1
/swap.img       none    swap    sw      0       0

# RAID volumes
UUID=7d1e0b52-tank  /tank  ext4  defaults,nofail,noatime  0  2
UUID=c2a9f1e3-fast  /fast  xfs   defaults,nofail  0  0
";

// ---------- users and groups ----------

/// A small NAS: the admin, a family member, and file-sharing-only accounts.
pub fn users() -> crate::users::Db {
    let passwd = "root:x:0:0:root:/root:/bin/bash
daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin
www-data:x:33:33:www-data:/var/www:/usr/sbin/nologin
systemd-network:x:998:998:systemd Network Management:/:/usr/sbin/nologin
server-manager:x:997:996::/nonexistent:/usr/sbin/nologin
nobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin
admin:x:1000:1000:Admin,,,:/home/admin:/bin/bash
maria:x:1001:1001:Maria Petrova:/home/maria:/bin/bash
timemachine:x:1002:1002:Time Machine backups:/TimeMachine:/usr/sbin/nologin
media:x:1003:1003:Plex and *arr apps:/Alpha/media:/usr/sbin/nologin
guest:x:1004:1004:Old guest account:/home/guest:/usr/sbin/nologin
";
    let group = "root:x:0:
adm:x:4:admin
sudo:x:27:admin
www-data:x:33:
plugdev:x:46:admin
users:x:100:
docker:x:990:admin
render:x:991:media
video:x:44:media
sambashare:x:992:admin,maria
server-manager:x:996:
server-manager-admin:x:995:
server-manager-viewer:x:994:maria
systemd-network:x:998:
nogroup:x:65534:
admin:x:1000:
maria:x:1001:
timemachine:x:1002:
media:x:1003:maria
guest:x:1004:
family:x:1005:admin,maria
";
    let shadow = "root:*:20000:0:99999:7:::
admin:$y$j9T$mock:20000:0:99999:7:::
maria:$y$j9T$mock:20000:0:99999:7:::
timemachine:$y$j9T$mock:20000:0:99999:7:::
media:!:20000:0:99999:7:::
guest:!$y$j9T$mock:20000:0:99999:7::1:
";
    let mut db = crate::users::Db::parse(passwd, group, shadow);
    db.samba = Some(crate::users::Db::parse_samba(
        "admin:1000:X:H:[U          ]:LCT-1:\nmaria:1001:X:H:[U          ]:LCT-1:\ntimemachine:1002:X:H:[U          ]:LCT-1:\nguest:1004:X:H:[DU         ]:LCT-1:\n",
    ));
    db
}
