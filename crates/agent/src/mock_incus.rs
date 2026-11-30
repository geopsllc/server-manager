//! A pretend Incus for --mock: starts uninstalled; "installing" flips it on.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use proto::{Vm, VmAction, VmImage, VmLimits, VmNetwork, VmOverview, VmPool, VmSnapshot, VmSnapshotOp};
use serde_json::Value;

const GIB: u64 = 1 << 30;

pub struct Fake {
    installed: bool,
    storage: String,
    /// When the install job "finishes".
    pending: Option<Instant>,
    vms: Vec<Vm>,
}

fn vm(name: &str, image: &str, cpus: u32, mem: u32, disk: u32, ip: &str, status: &str, network: &str) -> Vm {
    let running = status == "Running";
    Vm {
        name: name.into(),
        status: status.into(),
        kind: "virtual-machine".into(),
        image: image.into(),
        cpus: cpus.to_string(),
        memory: format!("{mem}GiB"),
        disk: format!("{disk}GiB"),
        memory_used: if running { mem as u64 * GIB * 2 / 5 } else { 0 },
        disk_used: (disk as u64 * GIB) / 6,
        addresses: if running { vec![ip.into(), format!("2600:1700:abcd::{}", &ip[ip.rfind('.').unwrap() + 1..])] } else { vec![] },
        network: network.into(),
        autostart: running,
        agent: running,
        created: "2026-11-20T09:14:00Z".into(),
        pool: "default".into(),
        ..Default::default()
    }
}

impl Fake {
    pub fn new() -> Self {
        Fake { installed: false, storage: String::new(), pending: None, vms: vec![] }
    }

    fn tick(&mut self) {
        let Some(t) = self.pending else { return };
        if Instant::now() < t {
            return;
        }
        self.pending = None;
        if !self.installed {
            self.installed = true;
            let net = "LAN via enp1s0";
            let mut a = vm("web", "Ubuntu 24.04", 2, 4, 20, "10.0.0.61", "Running", net);
            a.snapshots = vec![VmSnapshot { name: "before-upgrade".into(), created: "2026-11-25T18:02:00Z".into() }];
            self.vms = vec![a, vm("debian-test", "Debian 13", 1, 2, 10, "10.0.0.62", "Stopped", net)];
        }
    }

    pub fn overview(&mut self) -> VmOverview {
        self.tick();
        let networks = vec![VmNetwork {
            id: "macvlan:enp1s0".into(),
            label: "LAN via enp1s0".into(),
            note: "Its own MAC address on your LAN and an address from your DHCP server. This server itself can't reach it over the network (macvlan).".into(),
        }];
        VmOverview {
            installed: self.installed,
            running: self.installed,
            initialized: self.installed,
            kvm: true,
            version: if self.installed { "7.7".into() } else { String::new() },
            instances: if self.installed { self.vms.clone() } else { vec![] },
            pools: if self.installed {
                let src = if self.storage.is_empty() { "/var/lib/incus/storage-pools/default".to_string() } else { self.storage.clone() };
                vec![VmPool { name: "default".into(), driver: "dir".into(), source: src, total: 915 * GIB, used: 212 * GIB }]
            } else {
                vec![]
            },
            networks,
            docker: true,
            host_cpus: 8,
            host_memory: 28 * GIB,
            ..Default::default()
        }
    }

    pub fn is_running(&mut self, name: &str) -> bool {
        self.tick();
        self.vms.iter().any(|v| v.name == name && v.status == "Running")
    }

    fn get(&mut self, name: &str) -> Result<&mut Vm> {
        match self.vms.iter_mut().find(|v| v.name == name) {
            Some(v) => Ok(v),
            None => bail!("no VM named {name}"),
        }
    }

    pub fn action(&mut self, name: &str, a: VmAction) -> Result<String> {
        let v = self.get(name)?;
        let n = v.name.clone();
        let mem = v.memory.trim_end_matches("GiB").parse::<u64>().unwrap_or(1);
        let last = (10 + n.len() * 7) % 200 + 20;
        match a {
            VmAction::Start | VmAction::Restart => {
                if a == VmAction::Start && v.status == "Running" {
                    bail!("{n} is already running");
                }
                v.status = "Running".into();
                v.agent = true;
                v.memory_used = mem * GIB * 2 / 5;
                v.addresses = vec![format!("10.0.0.{last}"), format!("2600:1700:abcd::{last}")];
            }
            VmAction::Stop | VmAction::ForceStop => {
                if v.status != "Running" {
                    bail!("{n} isn't running");
                }
                v.status = "Stopped".into();
                v.agent = false;
                v.memory_used = 0;
                v.addresses.clear();
            }
        }
        Ok(match a {
            VmAction::Start => format!("{n} started"),
            VmAction::Restart => format!("{n} restarted"),
            _ => format!("{n} stopped"),
        })
    }

    pub fn delete(&mut self, name: &str) -> Result<String> {
        self.get(name)?;
        self.vms.retain(|v| v.name != name);
        Ok(format!("Deleted {name} and its disks"))
    }

    pub fn snapshot(&mut self, name: &str, op: VmSnapshotOp, snap: &str) -> Result<String> {
        let v = self.get(name)?;
        let have = v.snapshots.iter().any(|s| s.name == snap);
        match op {
            VmSnapshotOp::Create => {
                if have {
                    bail!("there's already a snapshot named {snap}");
                }
                v.snapshots.push(VmSnapshot { name: snap.into(), created: "2026-11-29T12:00:00Z".into() });
                Ok(format!("Snapshot {snap} of {name} taken"))
            }
            _ if !have => bail!("no snapshot named {snap}"),
            VmSnapshotOp::Restore => Ok(format!("{name} restored to {snap}")),
            VmSnapshotOp::Delete => {
                v.snapshots.retain(|s| s.name != snap);
                Ok(format!("Snapshot {snap} deleted"))
            }
        }
    }

    pub fn limits(&mut self, name: &str, l: &VmLimits) -> Result<String> {
        let v = self.get(name)?;
        let (cpus, mem) = (l.cpus.to_string(), format!("{}GiB", l.memory_gib));
        if v.status == "Running" && (v.cpus != cpus || v.memory != mem) {
            bail!("stop {name} first to change its CPUs or memory");
        }
        let cur = v.disk.trim_end_matches("GiB").parse::<u32>().unwrap_or(0);
        if l.disk_gib > 0 && l.disk_gib < cur {
            bail!("disks can only grow (it's {cur} GiB now)");
        }
        v.cpus = cpus;
        v.memory = mem;
        if l.disk_gib > 0 {
            v.disk = format!("{}GiB", l.disk_gib);
        }
        v.autostart = l.autostart;
        Ok(format!("Saved {name}"))
    }
}

pub fn finish_install(m: &Mutex<Fake>, storage: Option<String>) {
    let mut f = m.lock().unwrap();
    f.storage = storage.unwrap_or_default();
    f.pending = Some(Instant::now() + Duration::from_secs(2));
}

pub fn images() -> Vec<VmImage> {
    let mk = |alias: &str, os: &str, rel: &str, mb: u64| VmImage { alias: alias.into(), os: os.into(), release: rel.into(), description: format!("{os} {rel}"), size: mb << 20 };
    vec![
        mk("almalinux/10/cloud", "AlmaLinux", "10", 610),
        mk("almalinux/9/cloud", "AlmaLinux", "9", 580),
        mk("alpine/3.22/cloud", "Alpine", "3.22", 120),
        mk("archlinux/current/cloud", "Archlinux", "current", 540),
        mk("debian/13/cloud", "Debian", "13", 330),
        mk("debian/12/cloud", "Debian", "12", 310),
        mk("fedora/43/cloud", "Fedora", "43", 520),
        mk("rockylinux/10/cloud", "Rockylinux", "10", 640),
        mk("ubuntu/26.04/cloud", "Ubuntu", "26.04 LTS", 420),
        mk("ubuntu/24.04/cloud", "Ubuntu", "24.04 LTS", 390),
        mk("ubuntu/22.04/cloud", "Ubuntu", "22.04 LTS", 370),
    ]
}

/// Pretend to download, unpack and (maybe) start.
pub async fn create(st: &crate::incus::State, m: &Mutex<Fake>, name: &str, body: &Value, start: bool) -> Result<()> {
    if name.contains("fail") {
        tokio::time::sleep(Duration::from_secs(2)).await;
        bail!("Failed creating instance from image: mock failure (name contains \"fail\")");
    }
    for p in [12, 27, 45, 63, 81, 100] {
        tokio::time::sleep(Duration::from_millis(700)).await;
        crate::incus::set_progress(st, name, &format!("rootfs: {p}% (38.2MB/s)"));
    }
    for p in [30, 70, 100] {
        tokio::time::sleep(Duration::from_millis(500)).await;
        crate::incus::set_progress(st, name, &format!("Unpacking image: {p}%"));
    }
    let c = &body["config"];
    let num = |k: &str| c[k].as_str().unwrap_or("1").trim_end_matches("GiB").parse::<u32>().unwrap_or(1);
    let disk = body["devices"]["root"]["size"].as_str().unwrap_or("10GiB").trim_end_matches("GiB").parse::<u32>().unwrap_or(10);
    let eth = &body["devices"]["eth0"];
    let net = format!("LAN via {}", eth["parent"].as_str().unwrap_or(""));
    let alias = body["source"]["alias"].as_str().unwrap_or("");
    let image = images().into_iter().find(|i| i.alias == alias).map(|i| i.description).unwrap_or_else(|| alias.into());
    let mut v = vm(name, &image, num("limits.cpu"), num("limits.memory"), disk, "10.0.0.70", "Stopped", &net);
    v.autostart = c["boot.autostart"] == "true";
    v.disk_used = 2 * GIB;
    m.lock().unwrap().vms.push(v);
    if start {
        crate::incus::set_progress(st, name, "Starting");
        tokio::time::sleep(Duration::from_millis(800)).await;
        m.lock().unwrap().action(name, VmAction::Start)?;
    }
    Ok(())
}
