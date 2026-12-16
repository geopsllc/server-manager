//! Unprivileged metrics: CPU, memory, network, filesystems, temperatures.
//! Rates are sampled every 250 ms and streamed live; slow-changing details
//! (temperatures, link info, filesystems) are refreshed less often. The last
//! hour is kept in memory at 1 s resolution for the graphs.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sysinfo::{Components, Disks, Networks, System};
use tokio::sync::watch;

pub const INTERVAL: Duration = Duration::from_millis(250);
/// Ticks per history point (1 s).
const PER_POINT: u32 = 4;
/// Ticks between refreshes of temperatures and link details (2 s).
const SLOW_EVERY: u64 = 8;
/// Ticks between filesystem refreshes (30 s).
const FS_EVERY: u64 = 120;
const HISTORY: usize = 3600; // 1 hour at 1 s

#[derive(Debug, Clone, Serialize)]
pub struct SystemInfo {
    pub hostname: String,
    /// PRETTY_NAME from /etc/os-release ("Ubuntu 22.04.5 LTS"), the exact release.
    pub os: String,
    /// Server Manager's release tag ("v0.5.6", "nodes-v0.5.0-29"), or v + the crate version
    /// for a source build.
    pub version: String,
    pub kernel: String,
    pub arch: String,
    /// Cleaned-up model ("Intel Xeon E5-2643 v3"), without the clock speed.
    pub cpu_model: String,
    /// Logical CPUs (threads) across all sockets.
    pub cpu_cores: usize,
    /// Physical packages (sockets).
    pub cpu_sockets: usize,
    pub memory_total: u64,
    pub boot_time: u64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Snapshot {
    pub t: u64,
    pub uptime: u64,
    pub load: [f64; 3],
    pub cpu: f32,
    pub cores: Vec<f32>,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub net: Vec<NetIf>,
    /// Sum over physical interfaces (excludes lo, docker/veth, bridges).
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub filesystems: Vec<Filesystem>,
    /// One entry per CPU package (Linux hwmon coretemp/k10temp/zenpower).
    pub cpu_temps: Vec<CpuTemp>,
    /// Other sensors (chipset, ACPI, …). Drive temperatures are left out: they
    /// come from SMART, and reading drivetemp can wake a sleeping disk.
    pub temps: Vec<Temp>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CpuTemp {
    pub label: String,
    /// Package / Tctl temperature, if the sensor reports one.
    pub package: Option<f32>,
    pub core_min: Option<f32>,
    pub core_max: Option<f32>,
    pub cores: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetIf {
    pub name: String,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub rx_total: u64,
    pub tx_total: u64,
    pub rx_errors: u64,
    pub tx_errors: u64,
    pub mac: String,
    pub addrs: Vec<String>,
    /// Link details from sysfs/ethtool (Linux only).
    pub link: Option<link::Link>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Filesystem {
    pub mount: String,
    pub device: String,
    pub fs: String,
    pub total: u64,
    pub available: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Temp {
    pub label: String,
    pub celsius: f32,
}

/// Compact point for history graphs.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Point {
    pub t: u64,
    pub cpu: f32,
    pub mem: f32,
    pub rx: u64,
    pub tx: u64,
}

pub struct Metrics {
    pub info: SystemInfo,
    pub latest: watch::Receiver<Arc<Snapshot>>,
    history: Arc<Mutex<VecDeque<Point>>>,
}

/// PRETTY_NAME from /etc/os-release, else sysinfo's name and version.
fn os_name() -> String {
    let pretty = std::fs::read_to_string("/etc/os-release").ok().and_then(|t| t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim().trim_matches('"').to_string())));
    pretty.filter(|p| !p.is_empty()).unwrap_or_else(|| match (System::name(), System::os_version()) {
        (Some(n), Some(v)) => format!("{n} {v}"),
        (n, _) => n.or_else(System::long_os_version).unwrap_or_default(),
    })
}

impl Metrics {
    pub fn start() -> Self {
        let mut sys = System::new_all();
        let info = SystemInfo {
            hostname: System::host_name().unwrap_or_default(),
            os: os_name(),
            version: option_env!("SM_RELEASE").map(str::trim).filter(|r| !r.is_empty()).map(String::from).unwrap_or_else(|| format!("v{}", env!("CARGO_PKG_VERSION"))),
            kernel: System::kernel_version().unwrap_or_default(),
            arch: System::cpu_arch(),
            cpu_model: sys.cpus().first().map(|c| clean_cpu_model(c.brand())).unwrap_or_default(),
            cpu_cores: sys.cpus().len(),
            cpu_sockets: cpu_sockets(),
            memory_total: sys.total_memory(),
            boot_time: System::boot_time(),
        };
        let (tx, rx) = watch::channel(Arc::new(Snapshot::default()));
        let history = Arc::new(Mutex::new(VecDeque::with_capacity(HISTORY)));
        let hist = history.clone();

        tokio::task::spawn_blocking(move || {
            let mut nets = Networks::new_with_refreshed_list();
            let mut disks = Disks::new_with_refreshed_list();
            let mut comps = Components::new_with_refreshed_list();
            let mut slow = Slow::default();
            let mut acc = Accum::default();
            let mut tick = 0u64;
            let mut last = std::time::Instant::now();
            // Sleep to the next tick boundary so the cadence doesn't drift with work time.
            let mut next = last + INTERVAL;
            loop {
                std::thread::sleep(next.saturating_duration_since(std::time::Instant::now()));
                next += INTERVAL;
                let now = std::time::Instant::now();
                let elapsed = now.duration_since(last).as_secs_f64().max(0.001);
                last = now;

                sys.refresh_cpu_usage();
                sys.refresh_memory();
                nets.refresh(true);
                if tick.is_multiple_of(FS_EVERY) {
                    disks.refresh(true);
                }
                if tick.is_multiple_of(SLOW_EVERY) {
                    comps.refresh(false);
                    slow.refresh(&nets, &comps);
                }
                tick += 1;

                let snap = sample(&sys, &nets, &disks, &slow, elapsed);
                if let Some(point) = acc.add(&snap) {
                    let mut h = hist.lock().unwrap();
                    if h.len() == HISTORY {
                        h.pop_front();
                    }
                    h.push_back(point);
                }
                if tx.send(Arc::new(snap)).is_err() {
                    break;
                }
            }
        });
        Self { info, latest: rx, history }
    }

    pub fn history(&self) -> Vec<Point> {
        self.history.lock().unwrap().iter().copied().collect()
    }
}

/// Interfaces worth summing for the "total throughput" graph.
fn is_physical(name: &str) -> bool {
    !(name == "lo"
        || name.starts_with("veth")
        || name.starts_with("docker")
        || name.starts_with("br-")
        || name.starts_with("virbr")
        || name.starts_with("utun")
        || name.starts_with("awdl")
        || name.starts_with("llw")
        || name.starts_with("bridge")
        || name.starts_with("anpi")
        || name.starts_with("ap"))
}

/// Averages fast ticks into one history point per second.
#[derive(Default)]
struct Accum {
    n: u32,
    t: u64,
    cpu: f64,
    mem: f64,
    rx: u64,
    tx: u64,
}

impl Accum {
    fn add(&mut self, s: &Snapshot) -> Option<Point> {
        self.n += 1;
        self.t = s.t;
        self.cpu += s.cpu as f64;
        self.mem += if s.mem_total > 0 { s.mem_used as f64 / s.mem_total as f64 * 100.0 } else { 0.0 };
        self.rx += s.rx_bps;
        self.tx += s.tx_bps;
        if self.n < PER_POINT {
            return None;
        }
        let n = self.n as f64;
        let p = Point {
            t: self.t,
            cpu: (self.cpu / n) as f32,
            mem: (self.mem / n) as f32,
            rx: (self.rx as f64 / n) as u64,
            tx: (self.tx as f64 / n) as u64,
        };
        *self = Accum::default();
        Some(p)
    }
}

/// Details that change slowly, refreshed every couple of seconds.
#[derive(Default)]
struct Slow {
    links: HashMap<String, link::Link>,
    cpu_temps: Vec<CpuTemp>,
    temps: Vec<Temp>,
}

impl Slow {
    fn refresh(&mut self, nets: &Networks, comps: &Components) {
        let root = std::path::Path::new("/sys/class/net");
        self.links = nets.keys().filter_map(|name| Some((name.clone(), link::read(root, name)?))).collect();
        let t = temperatures(comps);
        self.cpu_temps = t.cpu_temps;
        self.temps = t.temps;
    }
}

fn sample(sys: &System, nets: &Networks, disks: &Disks, slow: &Slow, secs: f64) -> Snapshot {
    let la = System::load_average();
    let mut net: Vec<NetIf> = nets
        .iter()
        .map(|(name, d)| NetIf {
            name: name.clone(),
            rx_bps: (d.received() as f64 / secs) as u64,
            tx_bps: (d.transmitted() as f64 / secs) as u64,
            rx_total: d.total_received(),
            tx_total: d.total_transmitted(),
            rx_errors: d.total_errors_on_received(),
            tx_errors: d.total_errors_on_transmitted(),
            mac: d.mac_address().to_string(),
            addrs: sorted_addrs(d.ip_networks().iter().map(|ip| format!("{}/{}", ip.addr, ip.prefix)).collect()),
            link: slow.links.get(name).cloned(),
        })
        .collect();
    net.sort_by(|a, b| a.name.cmp(&b.name));

    // De-duplicate bind mounts / snaps / containers: keep one entry per device, real filesystems only.
    let mut seen = HashMap::new();
    let mut filesystems: Vec<Filesystem> = disks
        .iter()
        .filter(|d| {
            let fs = d.file_system().to_string_lossy();
            let mount = d.mount_point().to_string_lossy();
            !matches!(fs.as_ref(), "squashfs" | "overlay" | "tmpfs" | "devtmpfs" | "autofs")
                && !mount.starts_with("/snap/")
                && !mount.starts_with("/var/lib/docker")
                && !mount.starts_with("/System/Volumes")
                && d.total_space() > 0
        })
        .filter(|d| seen.insert(d.name().to_os_string(), ()).is_none())
        .map(|d| Filesystem {
            mount: d.mount_point().to_string_lossy().into_owned(),
            device: d.name().to_string_lossy().into_owned(),
            fs: d.file_system().to_string_lossy().into_owned(),
            total: d.total_space(),
            available: d.available_space(),
        })
        .collect();
    filesystems.sort_by(|a, b| a.mount.cmp(&b.mount));

    Snapshot {
        t: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
        uptime: System::uptime(),
        load: [la.one, la.five, la.fifteen],
        cpu: sys.global_cpu_usage(),
        cores: sys.cpus().iter().map(|c| c.cpu_usage()).collect(),
        mem_used: sys.used_memory(),
        mem_total: sys.total_memory(),
        swap_used: sys.used_swap(),
        swap_total: sys.total_swap(),
        rx_bps: net.iter().filter(|n| is_physical(&n.name)).map(|n| n.rx_bps).sum(),
        tx_bps: net.iter().filter(|n| is_physical(&n.name)).map(|n| n.tx_bps).sum(),
        net,
        filesystems,
        cpu_temps: slow.cpu_temps.clone(),
        temps: slow.temps.clone(),
    }
}

/// Stable order: IPv4, global IPv6, unique-local IPv6 (fc00::/7), link-local (fe80::/10).
fn sorted_addrs(mut addrs: Vec<String>) -> Vec<String> {
    fn rank(a: &str) -> u8 {
        let lower = a.to_ascii_lowercase();
        if !a.contains(':') {
            0
        } else if lower.starts_with("fe8") || lower.starts_with("fe9") || lower.starts_with("fea") || lower.starts_with("feb") {
            3
        } else if lower.starts_with("fc") || lower.starts_with("fd") {
            2
        } else {
            1
        }
    }
    addrs.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
    addrs
}

/// hwmon on Linux; sysinfo's component list elsewhere (macOS dev, no hwmon).
fn temperatures(comps: &Components) -> Snapshot {
    if let Some((cpu_temps, temps)) = hwmon::read(std::path::Path::new("/sys/class/hwmon")) {
        return Snapshot { cpu_temps, temps, ..Default::default() };
    }
    let temps = comps
        .iter()
        .filter_map(|c| Some(Temp { label: c.label().to_string(), celsius: c.temperature()? }))
        .filter(|t| t.celsius.is_finite() && t.celsius > 0.0)
        .collect();
    Snapshot { temps, ..Default::default() }
}

/// "Intel(R) Xeon(R) CPU E5-2643 v3 @ 3.40GHz" → "Intel Xeon E5-2643 v3";
/// "AMD Ryzen 9 5950X 16-Core Processor" → "AMD Ryzen 9 5950X";
/// "AMD Ryzen 9 7940HS w/ Radeon 780M Graphics" → "AMD Ryzen 9 7940HS".
pub fn clean_cpu_model(brand: &str) -> String {
    let mut s = brand.split(" @ ").next().unwrap_or(brand);
    // Integrated GPU suffix of AMD APUs.
    for sep in [" w/ ", " with "] {
        s = s.split(sep).next().unwrap_or(s);
    }
    let mut s = s.to_string();
    for junk in ["(R)", "(r)", "(TM)", "(tm)"] {
        s = s.replace(junk, "");
    }
    let words: Vec<&str> = s
        .split_whitespace()
        .filter(|w| !matches!(*w, "CPU" | "Processor") && !w.ends_with("-Core"))
        .collect();
    words.join(" ")
}

/// Distinct "physical id" values in /proc/cpuinfo (1 when absent, e.g. on ARM or macOS).
fn cpu_sockets() -> usize {
    let Ok(info) = std::fs::read_to_string("/proc/cpuinfo") else { return 1 };
    let ids: std::collections::HashSet<&str> = info
        .lines()
        .filter_map(|l| l.strip_prefix("physical id")?.split(':').nth(1).map(str::trim))
        .collect();
    ids.len().max(1)
}

pub mod link {
    use std::fs;
    use std::path::Path;

    use serde::Serialize;

    #[derive(Debug, Clone, Serialize, PartialEq)]
    pub struct Link {
        /// ethernet, wifi, bridge, bond, vlan, veth, tun, wireguard, loopback, virtual
        pub kind: String,
        /// up / down / dormant / unknown (kernel operstate)
        pub state: String,
        pub speed_mbps: Option<u32>,
        /// full / half
        pub duplex: Option<String>,
        /// Copper, Fiber, DAC … (ethtool port type)
        pub media: Option<String>,
        /// Kernel driver (e.g. ixgbe, igb, r8169)
        pub driver: Option<String>,
    }

    fn read_str(p: &Path) -> Option<String> {
        fs::read_to_string(p).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    pub fn read(root: &Path, name: &str) -> Option<Link> {
        let dir = root.join(name);
        if !dir.exists() {
            return None;
        }
        let devtype = read_str(&dir.join("uevent")).and_then(|u| {
            u.lines().find_map(|l| l.strip_prefix("DEVTYPE=").map(str::to_string))
        });
        let physical = dir.join("device").exists();
        let kind = if name == "lo" {
            "loopback"
        } else if dir.join("wireless").exists() || devtype.as_deref() == Some("wlan") {
            "wifi"
        } else if dir.join("bridge").exists() || devtype.as_deref() == Some("bridge") {
            "bridge"
        } else if dir.join("bonding").exists() || devtype.as_deref() == Some("bond") {
            "bond"
        } else if devtype.as_deref() == Some("vlan") {
            "vlan"
        } else if devtype.as_deref() == Some("wireguard") {
            "wireguard"
        } else if dir.join("tun_flags").exists() {
            "tun"
        } else if name.starts_with("veth") {
            "veth"
        } else if physical {
            "ethernet"
        } else {
            "virtual"
        }
        .to_string();

        let state = read_str(&dir.join("operstate")).unwrap_or_else(|| "unknown".into());
        // speed/duplex read EINVAL when the link is down; -1 / "unknown" when the driver can't tell.
        let speed_mbps = read_str(&dir.join("speed"))
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&s| s > 0 && s < 10_000_000)
            .map(|s| s as u32);
        let duplex = read_str(&dir.join("duplex")).filter(|d| d == "full" || d == "half");
        let driver = fs::read_link(dir.join("device/driver"))
            .ok()
            .and_then(|p| p.file_name()?.to_str().map(str::to_string));
        let media = match kind.as_str() {
            "ethernet" | "bond" => port(name),
            _ => None,
        };
        Some(Link { kind, state, speed_mbps, duplex, media, driver })
    }

    /// Port type via the unprivileged ETHTOOL_GSET ioctl.
    #[cfg(target_os = "linux")]
    fn port(name: &str) -> Option<String> {
        #[repr(C)]
        #[derive(Default)]
        struct EthtoolCmd {
            cmd: u32,
            supported: u32,
            advertising: u32,
            speed: u16,
            duplex: u8,
            port: u8,
            phy_address: u8,
            transceiver: u8,
            autoneg: u8,
            mdio_support: u8,
            maxtxpkt: u32,
            maxrxpkt: u32,
            speed_hi: u16,
            eth_tp_mdix: u8,
            eth_tp_mdix_ctrl: u8,
            lp_advertising: u32,
            reserved: [u32; 2],
        }
        #[repr(C)]
        struct IfReq {
            name: [libc::c_char; libc::IFNAMSIZ],
            data: *mut libc::c_void,
            _pad: [u8; 16],
        }
        const SIOCETHTOOL: libc::c_ulong = 0x8946;
        const ETHTOOL_GSET: u32 = 1;

        let bytes = name.as_bytes();
        if bytes.len() >= libc::IFNAMSIZ {
            return None;
        }
        let mut cmd = EthtoolCmd { cmd: ETHTOOL_GSET, ..Default::default() };
        let mut req = IfReq { name: [0; libc::IFNAMSIZ], data: &mut cmd as *mut _ as *mut libc::c_void, _pad: [0; 16] };
        for (d, s) in req.name.iter_mut().zip(bytes) {
            *d = *s as libc::c_char;
        }
        // SAFETY: plain socket + ioctl with correctly sized, initialised buffers; fd closed below.
        let ok = unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
            if fd < 0 {
                return None;
            }
            let r = libc::ioctl(fd, SIOCETHTOOL as _, &mut req);
            libc::close(fd);
            r == 0
        };
        if !ok {
            return None;
        }
        Some(
            match cmd.port {
                0x00 => "Copper",
                0x01 => "AUI",
                0x02 => "MII",
                0x03 => "Fiber",
                0x04 => "BNC",
                0x05 => "DAC",
                _ => return None,
            }
            .to_string(),
        )
    }

    #[cfg(not(target_os = "linux"))]
    fn port(_name: &str) -> Option<String> {
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_sysfs() {
            let root = std::env::temp_dir().join(format!("sm-net-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let eth = root.join("ens6");
            fs::create_dir_all(eth.join("device")).unwrap();
            fs::write(eth.join("operstate"), "up\n").unwrap();
            fs::write(eth.join("speed"), "10000\n").unwrap();
            fs::write(eth.join("duplex"), "full\n").unwrap();
            let br = root.join("br0");
            fs::create_dir_all(br.join("bridge")).unwrap();
            fs::write(br.join("operstate"), "up").unwrap();
            fs::write(br.join("speed"), "-1").unwrap();
            fs::write(br.join("duplex"), "unknown").unwrap();
            let wg = root.join("wg0");
            fs::create_dir_all(&wg).unwrap();
            fs::write(wg.join("uevent"), "DEVTYPE=wireguard\nINTERFACE=wg0\n").unwrap();

            let l = read(&root, "ens6").unwrap();
            assert_eq!((l.kind.as_str(), l.state.as_str(), l.speed_mbps, l.duplex.as_deref()), ("ethernet", "up", Some(10000), Some("full")));
            let l = read(&root, "br0").unwrap();
            assert_eq!((l.kind.as_str(), l.speed_mbps, l.duplex), ("bridge", None, None));
            assert_eq!(read(&root, "wg0").unwrap().kind, "wireguard");
            assert!(read(&root, "nope").is_none());
            fs::remove_dir_all(&root).unwrap();
        }
    }
}

mod hwmon {
    use std::fs;
    use std::path::Path;

    use super::{CpuTemp, Temp};

    const CPU_DRIVERS: &[&str] = &["coretemp", "k10temp", "zenpower"];
    /// Shown elsewhere (SMART) or would wake sleeping disks.
    const SKIP: &[&str] = &["nvme", "drivetemp"];

    fn read_str(p: &Path) -> Option<String> {
        fs::read_to_string(p).ok().map(|s| s.trim().to_string())
    }

    /// (label, °C) for every tempN_input of one hwmon device.
    fn sensors(dir: &Path) -> Vec<(String, f32)> {
        let mut out: Vec<(u32, String, f32)> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let f = e.file_name().into_string().ok()?;
                let n: u32 = f.strip_prefix("temp")?.strip_suffix("_input")?.parse().ok()?;
                let milli: f32 = read_str(&e.path())?.parse().ok()?;
                let c = milli / 1000.0;
                if !c.is_finite() || c <= 0.0 || c > 150.0 {
                    return None;
                }
                let label = read_str(&dir.join(format!("temp{n}_label"))).unwrap_or_else(|| format!("temp{n}"));
                Some((n, label, c))
            })
            .collect();
        out.sort_by_key(|(n, ..)| *n);
        out.into_iter().map(|(_, l, c)| (l, c)).collect()
    }

    /// The network interface of the PCI device a sensor sits on (NIC PHYs, NIC ASICs).
    fn net_iface(dev: &Path) -> Option<String> {
        let mut p = fs::canonicalize(dev.join("device")).ok()?;
        for _ in 0..6 {
            if let Some(name) = fs::read_dir(p.join("net")).ok().and_then(|d| d.flatten().filter_map(|e| e.file_name().into_string().ok()).min()) {
                return Some(name);
            }
            p = p.parent()?.to_path_buf();
        }
        None
    }

    /// Memory module number from an SPD sensor's I²C address (0x50 → 1, 0x51 → 2…).
    fn dimm_slot(dev: &Path) -> Option<u32> {
        let p = fs::canonicalize(dev.join("device")).ok()?;
        let addr = p.file_name()?.to_str()?.rsplit('-').next()?;
        u32::from_str_radix(addr, 16).ok().filter(|a| (0x50..=0x57).contains(a)).map(|a| a - 0x50 + 1)
    }

    /// What a sensor actually measures, in plain words.
    fn describe(name: &str, dev: &Path, label: &str, single: bool) -> String {
        let raw = label.is_empty() || label.starts_with("temp");
        let with = |base: &str| if single || raw { base.to_string() } else { format!("{base} {label}") };
        match name {
            "acpitz" => "Motherboard (ACPI)".into(),
            n if n.starts_with("pch_") => "Chipset".into(),
            // DDR5 (spd5118) and DDR4 (jc42) temperature sensors on each memory module.
            "spd5118" | "jc42" => match dimm_slot(dev) {
                Some(n) => format!("Memory module {n}"),
                None => "Memory module".into(),
            },
            "amdgpu" | "radeon" | "nouveau" | "i915" | "xe" => match label {
                "edge" => "GPU".into(),
                "junction" => "GPU hotspot".into(),
                "mem" => "GPU memory".into(),
                // nouveau / radeon give no label ("temp1"): just "GPU" when it's the only one.
                _ => with("GPU"),
            },
            n if n.starts_with("iwlwifi") || n.starts_with("ath1") || n.starts_with("mt79") => "Wi-Fi".into(),
            // Super I/O chips on desktop/server boards.
            n if ["nct6", "it87", "it86", "w83", "f71", "nct7"].iter().any(|p| n.starts_with(p)) => match label.to_ascii_uppercase().as_str() {
                "SYSTIN" => "Motherboard".into(),
                "CPUTIN" => "CPU socket".into(),
                "PCH_CHIP_TEMP" | "PCH_CHIP_CPU_MAX_TEMP" => "Chipset".into(),
                l if l.starts_with("AUXTIN") => format!("Motherboard aux {}", l.trim_start_matches("AUXTIN")),
                _ => with("Motherboard"),
            },
            n => match net_iface(dev) {
                // r8169 (Realtek PHY), mlx5, ixgbe, bnxt…: the NIC.
                Some(iface) => with(&format!("Network {iface}")),
                None => with(n),
            },
        }
    }

    pub fn read(root: &Path) -> Option<(Vec<CpuTemp>, Vec<Temp>)> {
        let mut devs: Vec<_> = fs::read_dir(root).ok()?.flatten().map(|e| e.path()).collect();
        if devs.is_empty() {
            return None;
        }
        // hwmon10 after hwmon9.
        devs.sort_by_key(|p| p.file_name().and_then(|n| n.to_str()?.strip_prefix("hwmon")?.parse::<u32>().ok()).unwrap_or(u32::MAX));

        // (package index for ordering, entry)
        let mut cpus: Vec<(u32, CpuTemp)> = Vec::new();
        let mut other = Vec::new();
        for dev in devs {
            let name = read_str(&dev.join("name")).unwrap_or_default();
            if SKIP.contains(&name.as_str()) {
                continue;
            }
            let readings = sensors(&dev);
            if readings.is_empty() {
                continue;
            }
            if CPU_DRIVERS.contains(&name.as_str()) {
                let mut pkg_id = cpus.len() as u32;
                let mut package = None;
                let mut cores = Vec::new();
                for (label, c) in &readings {
                    if let Some(id) = label.strip_prefix("Package id ") {
                        pkg_id = id.trim().parse().unwrap_or(pkg_id);
                        package = Some(*c);
                    } else if label == "Tctl" || label == "Tdie" {
                        // Tdie is the true die temp when both exist (older Ryzen offset Tctl).
                        if package.is_none() || label == "Tdie" {
                            package = Some(*c);
                        }
                    } else {
                        // coretemp "Core N", k10temp "TccdN".
                        cores.push(*c);
                    }
                }
                let fold = |f: fn(f32, f32) -> f32| cores.iter().copied().reduce(f);
                cpus.push((
                    pkg_id,
                    CpuTemp { label: String::new(), package, core_min: fold(f32::min), core_max: fold(f32::max), cores: cores.len() },
                ));
            } else {
                let single = readings.len() == 1;
                for (label, c) in readings {
                    other.push(Temp { label: describe(&name, &dev, &label, single), celsius: c });
                }
            }
        }
        // Same name twice (two identical NICs, say): number them.
        for i in 0..other.len() {
            let same: Vec<usize> = (0..other.len()).filter(|&j| other[j].label == other[i].label).collect();
            if same.len() > 1 && same[0] == i {
                let base = other[i].label.clone();
                for (k, j) in same.into_iter().enumerate() {
                    other[j].label = format!("{base} {}", k + 1);
                }
            }
        }
        cpus.sort_by_key(|(id, _)| *id);
        let n = cpus.len();
        let cpus = cpus
            .into_iter()
            .enumerate()
            .map(|(i, (_, mut t))| {
                t.label = if n == 1 { "CPU".into() } else { format!("CPU {}", i + 1) };
                t
            })
            .collect();
        Some((cpus, other))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn dev(root: &Path, n: u32, name: &str, temps: &[(&str, i32)]) {
            let d = root.join(format!("hwmon{n}"));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("name"), format!("{name}\n")).unwrap();
            for (i, (label, milli)) in temps.iter().enumerate() {
                fs::write(d.join(format!("temp{}_input", i + 1)), milli.to_string()).unwrap();
                if !label.is_empty() {
                    fs::write(d.join(format!("temp{}_label", i + 1)), label).unwrap();
                }
            }
        }

        #[test]
        fn groups_per_package() {
            let root = std::env::temp_dir().join(format!("sm-hwmon-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            dev(&root, 0, "acpitz", &[("", 27800)]);
            dev(&root, 1, "nvme", &[("Composite", 41000)]);
            dev(&root, 2, "coretemp", &[("Package id 1", 52000), ("Core 0", 47000), ("Core 1", 50000)]);
            dev(&root, 10, "coretemp", &[("Package id 0", 45000), ("Core 0", 40000), ("Core 1", 44000), ("Core 2", 42000)]);
            dev(&root, 3, "drivetemp", &[("", 33000)]);
            // phi: Realtek NIC PHY, two DDR5 modules, Wi-Fi, iGPU.
            let pci = root.join("devices/0000:01:00.0");
            fs::create_dir_all(pci.join("net/enp1s0")).unwrap();
            fs::create_dir_all(pci.join("mdio_bus/r8169-0-100/r8169-0-100:00")).unwrap();
            dev(&root, 4, "r8169_0_100:00", &[("", 51000)]);
            std::os::unix::fs::symlink(pci.join("mdio_bus/r8169-0-100/r8169-0-100:00"), root.join("hwmon4/device")).unwrap();
            for (n, addr) in [(5, "0-0050"), (6, "0-0051")] {
                fs::create_dir_all(root.join("devices/i2c-0").join(addr)).unwrap();
                dev(&root, n, "spd5118", &[("", 36000)]);
                std::os::unix::fs::symlink(root.join("devices/i2c-0").join(addr), root.join(format!("hwmon{n}/device"))).unwrap();
            }
            dev(&root, 7, "iwlwifi_1", &[("", 39000)]);
            dev(&root, 8, "amdgpu", &[("edge", 41000)]);
            dev(&root, 9, "nouveau", &[("", 54000)]);

            let (cpus, other) = read(&root).unwrap();
            assert_eq!(cpus.len(), 2);
            assert_eq!(cpus[0].label, "CPU 1");
            assert_eq!(cpus[0].package, Some(45.0));
            assert_eq!((cpus[0].core_min, cpus[0].core_max, cpus[0].cores), (Some(40.0), Some(44.0), 3));
            assert_eq!(cpus[1].label, "CPU 2");
            assert_eq!(cpus[1].package, Some(52.0));
            let labels: Vec<&str> = other.iter().map(|t| t.label.as_str()).collect();
            assert_eq!(labels, ["Motherboard (ACPI)", "Network enp1s0", "Memory module 1", "Memory module 2", "Wi-Fi", "GPU 1", "GPU 2"]);
            fs::remove_dir_all(&root).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{clean_cpu_model, sorted_addrs};

    #[test]
    fn address_order() {
        let got = sorted_addrs(
            ["fe80::202:c9ff:fe52:f68/64", "fd00:db8::f68/64", "2001:db8:6300:7380::50/128", "10.0.0.50/24"]
                .map(String::from)
                .to_vec(),
        );
        assert_eq!(got, ["10.0.0.50/24", "2001:db8:6300:7380::50/128", "fd00:db8::f68/64", "fe80::202:c9ff:fe52:f68/64"]);
    }

    #[test]
    fn cpu_names() {
        assert_eq!(clean_cpu_model("Intel(R) Xeon(R) CPU E5-2643 v3 @ 3.40GHz"), "Intel Xeon E5-2643 v3");
        assert_eq!(clean_cpu_model("AMD Ryzen 9 5950X 16-Core Processor"), "AMD Ryzen 9 5950X");
        assert_eq!(clean_cpu_model("11th Gen Intel(R) Core(TM) i7-1165G7 @ 2.80GHz"), "11th Gen Intel Core i7-1165G7");
        assert_eq!(clean_cpu_model("AMD EPYC 7302P 16-Core Processor"), "AMD EPYC 7302P");
        assert_eq!(clean_cpu_model("Apple M2"), "Apple M2");
        assert_eq!(clean_cpu_model("AMD Ryzen 9 7940HS w/ Radeon 780M Graphics"), "AMD Ryzen 9 7940HS");
        assert_eq!(clean_cpu_model("AMD Ryzen 7 5700G with Radeon Graphics"), "AMD Ryzen 7 5700G");
        assert_eq!(clean_cpu_model("AMD Ryzen AI 9 HX 370 w/ Radeon 890M"), "AMD Ryzen AI 9 HX 370");
    }
}
