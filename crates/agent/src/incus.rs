//! Virtual machines with Incus: its REST API on /var/lib/incus/unix.socket,
//! installed from Zabbly's repository (the Incus maintainers' packages) as a
//! background software job.
//!
//! VMs go straight onto the LAN with macvlan on a wired adapter (their own MAC
//! addresses, DHCP from the LAN). No NAT network or bridge is created, and the
//! host's network setup is never touched.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use proto::validate::{image_alias, password as valid_password, username as valid_user, vm_name};
use proto::{NewVm, Vm, VmIpMode, VmAction, VmCreating, VmImage, VmLimits, VmNetwork, VmOverview, VmPool, VmSnapshot, VmSnapshotOp, VmTerm};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::{info, warn};

use crate::docker::{quote, unix_http};
use crate::software;

pub const SOCKET: &str = "/var/lib/incus/unix.socket";
const INCUS_BINS: &[&str] = &["/usr/bin/incus", "/opt/incus/bin/incus"];
const IMAGES: &str = "https://images.linuxcontainers.org";
const STREAMS: &str = "https://images.linuxcontainers.org/streams/v1/images.json";
const ZABBLY_KEY: &str = "https://pkgs.zabbly.com/key.asc";
const ZABBLY_FPR: &str = "4EFC590696CB15B87C73A3AD82CC8797C838DCFD";
const KEYRING: &str = "/etc/apt/keyrings/zabbly.asc";
const SOURCES: &str = "/etc/apt/sources.list.d/zabbly-incus-stable.sources";
const PREFS: &str = "/etc/apt/preferences.d/zabbly-incus";
/// Above Ubuntu Pro's ESM pin (510), which would otherwise pick Ubuntu's older
/// incus (and its separate QEMU stack) over Zabbly's.
const ZABBLY_PIN: &str = "Package: *\nPin: origin pkgs.zabbly.com\nPin-Priority: 600\n";
const CATALOG_TTL: Duration = Duration::from_secs(6 * 3600);

pub struct State {
    pub mock: Option<Mutex<crate::mock_incus::Fake>>,
    creating: Mutex<Vec<VmCreating>>,
    catalog: Mutex<Option<(Instant, Vec<VmImage>)>>,
    state_dir: Option<PathBuf>,
}

impl State {
    pub fn new(mock: bool, state_dir: Option<&Path>) -> Self {
        State {
            mock: mock.then(|| Mutex::new(crate::mock_incus::Fake::new())),
            creating: Default::default(),
            catalog: Default::default(),
            state_dir: state_dir.map(Path::to_path_buf),
        }
    }
}

// ---------- REST ----------

/// A request; returns the whole response document (sync or async).
async fn api(method: &str, path: &str, body: Option<&Value>, timeout: Duration) -> Result<Value> {
    let r = unix_http(SOCKET, method, path, body, timeout, "Incus").await?;
    let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    if r.status >= 400 || v["type"] == "error" {
        let msg = v["error"].as_str().filter(|e| !e.is_empty()).map(str::to_string);
        bail!("{}", msg.unwrap_or_else(|| format!("Incus returned HTTP {}", r.status)));
    }
    Ok(v)
}

async fn get(path: &str) -> Result<Value> {
    Ok(api("GET", path, None, Duration::from_secs(30)).await?["metadata"].take())
}

/// Wait for a background operation; Err with Incus's message when it failed.
async fn wait(op: &str, secs: u64) -> Result<Value> {
    let v = api("GET", &format!("{op}/wait?timeout={secs}"), None, Duration::from_secs(secs + 10)).await?;
    let m = &v["metadata"];
    match m["status"].as_str() {
        Some("Success") => Ok(m.clone()),
        Some("Running") | Some("Pending") => bail!("still running after {secs} s"),
        _ => bail!("{}", m["err"].as_str().filter(|e| !e.is_empty()).unwrap_or("the operation failed")),
    }
}

/// Run an async request to completion.
async fn run(method: &str, path: &str, body: Option<&Value>, secs: u64) -> Result<Value> {
    let v = api(method, path, body, Duration::from_secs(60)).await?;
    match v["operation"].as_str().filter(|o| !o.is_empty()) {
        Some(op) => wait(op, secs).await,
        None => Ok(v["metadata"].clone()),
    }
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

fn enc(name: &str) -> &str {
    // Names are validated (letters, digits, '-'), so they're URL-safe as is.
    name
}

// ---------- host ----------

fn installed() -> bool {
    INCUS_BINS.iter().any(|b| Path::new(b).exists())
}

fn host_cpus() -> u32 {
    std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1)
}

fn host_memory() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("MemTotal:")?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()))
        .map(|k| k * 1024)
        .unwrap_or(0)
}

/// LAN attachments: macvlan on each wired adapter that is up (Wi-Fi can't do
/// it), the one with the default route first. VMs get their own MAC on the LAN.
pub fn host_networks(root: &Path, route: &str) -> Vec<VmNetwork> {
    let main = route_iface(route);
    let mut names: Vec<String> = std::fs::read_dir(root).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    names.sort_by_key(|n| (Some(n) != main.as_ref(), n.clone()));
    let mut out = vec![];
    for n in names {
        let d = root.join(&n);
        let wired = d.join("device").exists() && !d.join("wireless").exists() && !d.join("phy80211").exists() && !d.join("bridge").exists();
        let up = std::fs::read_to_string(d.join("operstate")).map(|s| s.trim() == "up").unwrap_or(false);
        if wired && up {
            out.push(VmNetwork {
                id: format!("macvlan:{n}"),
                label: format!("LAN via {n}"),
                note: "Its own MAC address on your LAN and an address from your DHCP server. This server itself can't reach it over the network (macvlan).".into(),
            });
        }
    }
    out
}

/// The interface carrying the default route (from /proc/net/route).
fn route_iface(route: &str) -> Option<String> {
    route.lines().skip(1).find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.len() > 2 && f[1] == "00000000").then(|| f[0].to_string())
    })
}

/// The NIC device for a network choice.
fn nic(id: &str) -> Result<Value> {
    let (kind, parent) = id.split_once(':').context("invalid network")?;
    let ok = !parent.is_empty() && parent.len() <= 15 && parent.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if !ok {
        bail!("invalid network");
    }
    Ok(match kind {
        "macvlan" => json!({"type": "nic", "nictype": "macvlan", "parent": parent, "name": "eth0"}),
        _ => bail!("invalid network"),
    })
}

// ---------- overview ----------

pub async fn overview(st: &'static State, sw: &'static software::State) -> VmOverview {
    let job = software::job(sw).filter(|j| j.title.contains("Incus"));
    let creating = st.creating.lock().unwrap().clone();
    if let Some(m) = &st.mock {
        let mut o = m.lock().unwrap().overview();
        o.job = job;
        o.creating = creating;
        hide_in_progress(&mut o);
        return o;
    }
    let mut o = VmOverview {
        installed: installed(),
        kvm: Path::new("/dev/kvm").exists(),
        job,
        creating,
        docker: Path::new("/var/run/docker.sock").exists(),
        host_cpus: host_cpus(),
        host_memory: host_memory(),
        ..Default::default()
    };
    o.networks = host_networks(Path::new("/sys/class/net"), &std::fs::read_to_string("/proc/net/route").unwrap_or_default());
    if !o.installed {
        return o;
    }
    if let Err(e) = load(&mut o).await {
        o.error = Some(format!("{e:#}"));
    }
    hide_in_progress(&mut o);
    o
}

/// Incus lists a new VM as soon as it exists, while it is still being set up
/// and started; show only its "creating" row until that finishes.
fn hide_in_progress(o: &mut VmOverview) {
    let busy: Vec<&str> = o.creating.iter().filter(|c| c.error.is_none()).map(|c| c.name.as_str()).collect();
    o.instances.retain(|v| !busy.contains(&v.name.as_str()));
}

async fn load(o: &mut VmOverview) -> Result<()> {
    let server = get("/1.0").await?;
    o.running = true;
    o.version = s(&server["environment"]["server_version"]);
    let pools = get("/1.0/storage-pools?recursion=1").await?;
    for p in pools.as_array().into_iter().flatten() {
        let name = s(&p["name"]);
        let res = get(&format!("/1.0/storage-pools/{}/resources", enc(&name))).await.unwrap_or_default();
        o.pools.push(VmPool {
            driver: s(&p["driver"]),
            source: s(&p["config"]["source"]),
            total: res["space"]["total"].as_u64().unwrap_or(0),
            used: res["space"]["used"].as_u64().unwrap_or(0),
            name,
        });
    }
    o.initialized = !o.pools.is_empty();
    let list = get("/1.0/instances?recursion=2").await?;
    o.instances = list.as_array().into_iter().flatten().map(to_vm).collect();
    o.instances.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(())
}

pub fn to_vm(v: &Value) -> Vm {
    let c = &v["config"];
    let st = &v["state"];
    let mut image = [s(&c["image.os"]), s(&c["image.release"])].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
    if image.is_empty() {
        image = s(&c["image.description"]);
    }
    let mut addresses: Vec<(bool, String)> = vec![];
    if let Some(nets) = st["network"].as_object() {
        for (iface, n) in nets {
            if iface == "lo" {
                continue;
            }
            for a in n["addresses"].as_array().into_iter().flatten() {
                if a["scope"] == "global" {
                    addresses.push((a["family"] != "inet", s(&a["address"])));
                }
            }
        }
    }
    addresses.sort();
    let devs = &v["expanded_devices"];
    let nicdev = devs.as_object().and_then(|d| d.get("eth0").filter(|x| x["type"] == "nic").or_else(|| d.values().find(|x| x["type"] == "nic")));
    let network = match nicdev {
        Some(n) if n["nictype"] == "macvlan" => format!("LAN via {}", s(&n["parent"])),
        Some(n) if n["nictype"] == "bridged" => format!("bridge {}", s(&n["parent"])),
        Some(n) if n["network"].is_string() => s(&n["network"]),
        _ => String::new(),
    };
    let snapshots = v["snapshots"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|x| VmSnapshot { name: s(&x["name"]).rsplit('/').next().unwrap_or("").to_string(), created: s(&x["created_at"]) })
        .collect();
    Vm {
        name: s(&v["name"]),
        status: s(&v["status"]),
        kind: s(&v["type"]),
        description: s(&v["description"]),
        image,
        cpus: s(&c["limits.cpu"]),
        memory: s(&c["limits.memory"]),
        disk: s(&devs["root"]["size"]),
        pool: s(&devs["root"]["pool"]),
        memory_used: st["memory"]["usage"].as_u64().unwrap_or(0),
        disk_used: st["disk"]["root"]["usage"].as_u64().unwrap_or(0),
        addresses: addresses.into_iter().map(|(_, a)| a).collect(),
        network,
        autostart: c["boot.autostart"] == "true",
        agent: st["processes"].as_i64().unwrap_or(-1) > 0,
        created: s(&v["created_at"]),
        snapshots,
    }
}

// ---------- install / init ----------

fn codename() -> Result<String> {
    let os = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let c = os.lines().find_map(|l| l.strip_prefix("VERSION_CODENAME=")).map(|v| v.trim_matches('"').to_string()).unwrap_or_default();
    if c.is_empty() || !c.chars().all(|x| x.is_ascii_lowercase()) {
        bail!("couldn't tell which Ubuntu release this is");
    }
    Ok(c)
}

fn arch() -> &'static str {
    if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" }
}

/// Folder for the storage pool: absolute, plain, and empty (or not there yet).
fn check_storage(p: &str) -> Result<()> {
    let ok = p.starts_with('/') && p.len() > 1 && p.len() <= 200 && !p.contains("..") && !p.ends_with('/') && p.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c));
    if !ok {
        bail!("pick a folder like /Alpha/vms (letters, digits, / . _ - only)");
    }
    if ["/etc", "/usr", "/bin", "/boot", "/dev", "/proc", "/sys", "/root", "/home", "/var", "/var/lib"].contains(&p) {
        bail!("{p} can't hold the VM storage; pick or create a dedicated folder");
    }
    if let Ok(mut d) = std::fs::read_dir(p) {
        if d.next().is_some() {
            bail!("{p} isn't empty; Incus needs an empty folder (or one that doesn't exist yet)");
        }
    }
    Ok(())
}

pub fn preseed(storage: Option<&str>) -> Value {
    let cfg = storage.map(|p| json!({"source": p})).unwrap_or(json!({}));
    json!({
        "storage_pools": [{"name": "default", "driver": "dir", "config": cfg}],
        "profiles": [{"name": "default", "devices": {"root": {"path": "/", "pool": "default", "type": "disk"}}}],
    })
}

/// Install Incus from Zabbly (if missing) and initialize it (if needed), as a software job.
pub async fn setup(st: &'static State, sw: &'static software::State, storage: Option<String>) -> Result<String> {
    let storage = storage.map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty());
    if let Some(p) = &storage {
        if st.mock.is_none() {
            check_storage(p)?;
        }
    }
    if let Some(m) = &st.mock {
        let cmds = vec![vec!["apt-get".into(), "install".into(), "incus".into()], vec!["incus".into(), "admin".into(), "init".into()]];
        let r = software::start(sw, "Install Incus", cmds).await?;
        crate::mock_incus::finish_install(m, storage);
        return Ok(r);
    }
    let have = installed();
    let ready = have && get("/1.0/storage-pools").await.map(|p| p.as_array().is_some_and(|a| !a.is_empty())).unwrap_or(false);
    if ready {
        bail!("Incus is already installed and set up");
    }
    let dir = st.state_dir.clone().context("no state directory")?;
    let mut cmds: Vec<Vec<String>> = vec![];
    let v = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    if !have {
        let sources = dir.join("zabbly-incus-stable.sources");
        std::fs::write(
            &sources,
            format!("Enabled: yes\nTypes: deb\nURIs: https://pkgs.zabbly.com/incus/stable\nSuites: {}\nComponents: main\nArchitectures: {}\nSigned-By: {KEYRING}\n", codename()?, arch()),
        )?;
        cmds.push(v(&["install", "-d", "-m", "0755", "/etc/apt/keyrings"]));
        cmds.push(v(&["curl", "-fsSL", "-o", KEYRING, ZABBLY_KEY]));
        // Only trust the key Zabbly publishes for these packages.
        cmds.push(v(&[
            "sh",
            "-c",
            &format!("gpg --show-keys --with-colons {KEYRING} | grep -q '^fpr:*{ZABBLY_FPR}:' || {{ echo 'The Zabbly key does not have the expected fingerprint'; rm -f {KEYRING}; exit 1; }}"),
        ]));
        cmds.push(v(&["install", "-m", "0644", &sources.display().to_string(), SOURCES]));
        let prefs = dir.join("zabbly-incus.pref");
        std::fs::write(&prefs, ZABBLY_PIN)?;
        cmds.push(v(&["install", "-m", "0644", &prefs.display().to_string(), PREFS]));
        cmds.push(software::apt_get(&["update"]));
        cmds.push(software::apt_get(&["install", "incus"]));
    }
    let seed = dir.join("incus-preseed.yaml");
    // JSON is valid YAML.
    std::fs::write(&seed, serde_json::to_string_pretty(&preseed(storage.as_deref()))?)?;
    if let Some(p) = &storage {
        cmds.push(v(&["install", "-d", "-m", "0711", p]));
    }
    cmds.push(v(&["sh", "-c", &format!("incus admin init --preseed < {}", quote(&seed.display().to_string()))]));
    software::start(sw, if have { "Set up Incus" } else { "Install Incus" }, cmds).await
}

// ---------- image catalog ----------

/// cloud-init ("cloud" variant) VM images for this architecture from a simplestreams index.
pub fn parse_streams(v: &Value, arch: &str) -> Vec<VmImage> {
    let mut out: Vec<VmImage> = vec![];
    for (_, p) in v["products"].as_object().into_iter().flatten() {
        if p["arch"] != arch || p["variant"] != "cloud" {
            continue;
        }
        // Latest version that has a VM disk.
        let Some(size) = p["versions"].as_object().and_then(|vs| {
            let mut keys: Vec<&String> = vs.keys().collect();
            keys.sort();
            // The VM disk's file is "disk.qcow2" with ftype "disk-kvm.img"; match on the ftype.
            keys.iter().rev().find_map(|k| vs[*k]["items"].as_object()?.values().find(|i| i["ftype"] == "disk-kvm.img")?["size"].as_u64())
        }) else {
            continue;
        };
        let aliases: Vec<&str> = p["aliases"].as_str().unwrap_or("").split(',').map(str::trim).filter(|a| a.ends_with("/cloud")).collect();
        // Prefer the numbered one ("ubuntu/24.04/cloud" over "ubuntu/noble/cloud").
        let Some(alias) = aliases.iter().find(|a| a.split('/').nth(1).is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))).or(aliases.first()) else {
            continue;
        };
        let os = s(&p["os"]);
        // "24.04 (noble)" when the release is a codename with a numbered alias.
        let release = s(&p["release"]);
        let number = alias.split('/').nth(1).unwrap_or("");
        let title = if number != release && number.starts_with(|c: char| c.is_ascii_digit()) { format!("{number} ({release})") } else { release };
        out.push(VmImage { alias: alias.to_string(), description: format!("{os} {title}"), os, release: title, size });
    }
    out.sort_by(|a, b| a.os.to_lowercase().cmp(&b.os.to_lowercase()).then(natural(&b.release).cmp(&natural(&a.release))));
    out.dedup_by(|a, b| a.alias == b.alias);
    out
}

/// Sort key: "24.04" above "9", numbered releases above "edge" / "current".
fn natural(r: &str) -> (u8, Vec<u64>, String) {
    let nums: Vec<u64> = r.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect();
    // Sorted newest first: numbered releases before rolling ones (edge, current, tumbleweed).
    (if nums.is_empty() { 0 } else { 1 }, nums, r.to_string())
}

pub async fn images(st: &'static State, refresh: bool) -> Result<Vec<VmImage>> {
    if !refresh {
        if let Some((t, imgs)) = st.catalog.lock().unwrap().as_ref() {
            if t.elapsed() < CATALOG_TTL {
                return Ok(imgs.clone());
            }
        }
    }
    let imgs = if st.mock.is_some() {
        crate::mock_incus::images()
    } else {
        let out = Command::new("/usr/bin/curl").args(["-fsSL", "--max-time", "60", STREAMS]).output().await.context("running curl")?;
        if !out.status.success() {
            bail!("couldn't download the image list from {IMAGES}: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let v: Value = serde_json::from_slice(&out.stdout).context("the image list isn't valid JSON")?;
        let imgs = parse_streams(&v, arch());
        if imgs.is_empty() {
            bail!("the image list from {IMAGES} has no VM images for {}", arch());
        }
        imgs
    };
    *st.catalog.lock().unwrap() = Some((Instant::now(), imgs.clone()));
    Ok(imgs)
}

// ---------- create ----------

fn check_keys(keys: &str) -> Result<Vec<String>> {
    let mut out = vec![];
    for l in keys.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let ok = l.len() < 8192 && ["ssh-", "ecdsa-", "sk-"].iter().any(|p| l.starts_with(p)) && l.split_whitespace().count() >= 2 && !l.chars().any(|c| c.is_control());
        if !ok {
            bail!("that doesn't look like an SSH public key: {}", l.chars().take(40).collect::<String>());
        }
        out.push(l.to_string());
    }
    Ok(out)
}

async fn hash_password(pw: &str, mock: bool) -> Result<String> {
    if mock {
        return Ok("$6$mock$hash".into());
    }
    let mut child = Command::new("/usr/bin/openssl")
        .args(["passwd", "-6", "-stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .context("running openssl")?;
    let mut w = child.stdin.take().context("stdin")?;
    w.write_all(format!("{pw}\n").as_bytes()).await?;
    drop(w);
    let out = child.wait_with_output().await?;
    let h = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || !h.starts_with("$6$") {
        bail!("couldn't hash the password");
    }
    Ok(h)
}

/// cloud-init user-data: one sudo user with a password and/or SSH keys, and an
/// SSH server (the linuxcontainers.org cloud images don't ship one).
pub fn user_data(user: &str, hash: Option<&str>, keys: &[String], no_ipv6: bool) -> String {
    let mut u = json!({
        "name": user,
        "shell": "/bin/bash",
        "sudo": "ALL=(ALL) NOPASSWD:ALL",
        "lock_passwd": hash.is_none(),
    });
    if let Some(h) = hash {
        u["hashed_passwd"] = json!(h);
    }
    if !keys.is_empty() {
        u["ssh_authorized_keys"] = json!(keys);
    }
    // JSON is valid YAML; cloud-init only needs the header line.
    let mut cfg = json!({
        "users": [u],
        "ssh_pwauth": hash.is_some(),
        "package_update": true,
        "packages": ["openssh-server"],
        // The unit is "ssh" on Debian/Ubuntu and "sshd" elsewhere.
        "runcmd": ["systemctl enable --now ssh 2>/dev/null || systemctl enable --now sshd"],
    });
    if no_ipv6 {
        // The network config already turns off router adverts and DHCPv6; this
        // also removes link-local addresses, on every renderer, at every boot.
        cfg["write_files"] = json!([{"path": NO_IPV6_SYSCTL, "content": "net.ipv6.conf.all.disable_ipv6 = 1\nnet.ipv6.conf.default.disable_ipv6 = 1\n"}]);
        cfg["runcmd"].as_array_mut().unwrap().insert(0, json!(format!("sysctl -q -p {NO_IPV6_SYSCTL}")));
    }
    format!("#cloud-config\n{cfg}\n")
}

const NO_IPV6_SYSCTL: &str = "/etc/sysctl.d/60-no-ipv6.conf";

fn cidr<T: std::str::FromStr>(s: &str, max: u8, what: &str) -> Result<(T, u8)> {
    let bad = || anyhow::anyhow!("{what}: an address with its prefix length, like {}", if max == 32 { "192.0.2.50/24" } else { "2001:db8::50/64" });
    let (a, p) = s.trim().split_once('/').ok_or_else(bad)?;
    let a: T = a.parse().map_err(|_| bad())?;
    let p: u8 = p.parse().map_err(|_| bad())?;
    if p == 0 || p > max {
        return Err(bad());
    }
    Ok((a, p))
}

fn same_net(a: u128, b: u128, prefix: u8, bits: u8) -> bool {
    let shift = bits - prefix;
    (a >> shift) == (b >> shift)
}

/// cloud-init network-config (v2) for the VM's adapter, matched by MAC, and
/// whether IPv6 is off. None when everything is automatic and no DNS is set,
/// so the image keeps its own default.
pub fn network_config(n: &NewVm, mac: &str) -> Result<Option<(String, bool)>> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    let dns: Vec<IpAddr> = n
        .dns
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|x| !x.is_empty())
        .map(|x| x.parse().map_err(|_| anyhow::anyhow!("DNS server {x:?} isn't an IP address")))
        .collect::<Result<_>>()?;
    if dns.len() > 3 {
        bail!("DNS: three servers at most");
    }
    if n.ipv4 == VmIpMode::Auto && n.ipv6 == VmIpMode::Auto && dns.is_empty() {
        return Ok(None);
    }
    if n.ipv4 == VmIpMode::Off && n.ipv6 == VmIpMode::Off {
        bail!("turn on IPv4 or IPv6, or the VM has no network");
    }
    let mut e = json!({"match": {"macaddress": mac}, "dhcp4": n.ipv4 == VmIpMode::Auto, "dhcp6": n.ipv6 == VmIpMode::Auto});
    let mut addresses: Vec<String> = vec![];
    let mut routes: Vec<Value> = vec![];
    let mut gateway = false;
    if n.ipv4 == VmIpMode::Manual {
        let (a, p) = cidr::<Ipv4Addr>(&n.ipv4_address, 32, "IPv4 address")?;
        let (ai, host) = (u32::from(a) as u128, 32 - p);
        if a.is_unspecified() || a.is_multicast() || a.is_loopback() || a.is_broadcast() {
            bail!("IPv4 address: {a} can't be a VM's address");
        }
        if host >= 2 {
            let m = (1u128 << host) - 1;
            if ai & m == 0 || ai & m == m {
                bail!("IPv4 address: {a} is the network or broadcast address of /{p}");
            }
        }
        addresses.push(format!("{a}/{p}"));
        let g = n.ipv4_gateway.trim();
        if !g.is_empty() {
            let gw: Ipv4Addr = g.parse().map_err(|_| anyhow::anyhow!("IPv4 gateway {g:?} isn't an IPv4 address"))?;
            if gw == a || !same_net(u32::from(gw) as u128, ai, p, 32) {
                bail!("IPv4 gateway: {gw} isn't another address in {a}/{p}");
            }
            routes.push(json!({"to": "0.0.0.0/0", "via": gw.to_string()}));
            gateway = true;
        }
    }
    if n.ipv6 == VmIpMode::Manual {
        let (a, p) = cidr::<Ipv6Addr>(&n.ipv6_address, 128, "IPv6 address")?;
        if a.is_unspecified() || a.is_multicast() || a.is_loopback() || (a.segments()[0] & 0xffc0) == 0xfe80 {
            bail!("IPv6 address: {a} can't be a VM's address");
        }
        addresses.push(format!("{a}/{p}"));
        let g = n.ipv6_gateway.trim();
        if !g.is_empty() {
            let gw: Ipv6Addr = g.parse().map_err(|_| anyhow::anyhow!("IPv6 gateway {g:?} isn't an IPv6 address"))?;
            let link_local = (gw.segments()[0] & 0xffc0) == 0xfe80;
            if gw == a || !(link_local || same_net(u128::from(gw), u128::from(a), p, 128)) {
                bail!("IPv6 gateway: {gw} isn't in {a}/{p} or link-local (fe80::…)");
            }
            routes.push(json!({"to": "::/0", "via": gw.to_string()}));
            gateway = true;
        }
    }
    if n.ipv6 != VmIpMode::Auto {
        e["accept-ra"] = json!(false);
    }
    if n.ipv6 == VmIpMode::Off {
        e["link-local"] = json!([]);
    }
    for d in &dns {
        match d {
            IpAddr::V4(_) if n.ipv4 == VmIpMode::Off => bail!("DNS server {d}: IPv4 is off"),
            IpAddr::V6(_) if n.ipv6 == VmIpMode::Off => bail!("DNS server {d}: IPv6 is off"),
            _ => {}
        }
    }
    // Nothing automatic: first boot installs the SSH server, so it needs a way out.
    if n.ipv4 != VmIpMode::Auto && n.ipv6 != VmIpMode::Auto && (!gateway || dns.is_empty()) {
        bail!("with no automatic setup the VM needs a gateway and a DNS server (first boot downloads the SSH server)");
    }
    if !addresses.is_empty() {
        e["addresses"] = json!(addresses);
    }
    if !routes.is_empty() {
        e["routes"] = json!(routes);
    }
    if !dns.is_empty() {
        e["nameservers"] = json!({"addresses": dns.iter().map(|d| d.to_string()).collect::<Vec<_>>()});
    }
    let cfg = json!({"version": 2, "ethernets": {"lan": e}});
    Ok(Some((format!("{cfg}\n"), n.ipv6 == VmIpMode::Off)))
}

/// A random locally administered MAC in Incus' range, so the network config can
/// name the adapter before Incus creates it.
fn random_mac() -> Result<String> {
    let mut b = [0u8; 3];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("random: {e}"))?;
    Ok(format!("10:66:6a:{:02x}:{:02x}:{:02x}", b[0], b[1], b[2]))
}

pub async fn create(st: &'static State, sw: &'static software::State, n: NewVm) -> Result<String> {
    let o = overview(st, sw).await;
    if !o.initialized {
        bail!("set up Incus first");
    }
    if !vm_name(&n.name) {
        bail!("Names start with a letter and use only letters, digits and - (63 at most)");
    }
    if o.instances.iter().any(|v| v.name == n.name) || o.creating.iter().any(|c| c.name == n.name && c.error.is_none()) {
        bail!("there's already a VM named {}", n.name);
    }
    if !image_alias(&n.image) {
        bail!("pick an image");
    }
    if n.cpus == 0 || n.cpus > o.host_cpus.max(1) {
        bail!("CPUs: 1 to {}", o.host_cpus);
    }
    let max_gib = (o.host_memory / (1 << 30)).max(1) as u32;
    if n.memory_gib == 0 || n.memory_gib > max_gib {
        bail!("memory: 1 to {max_gib} GiB");
    }
    if !(4..=16384).contains(&n.disk_gib) {
        bail!("disk: 4 GiB or more");
    }
    if !o.networks.iter().any(|x| x.id == n.network) {
        bail!("pick a network");
    }
    if !o.pools.iter().any(|p| p.name == n.pool) {
        bail!("pick a storage pool");
    }
    if !valid_user(&n.user) || n.user == "root" {
        bail!("the login name: lowercase letters, digits, _ and - (not root)");
    }
    let keys = check_keys(&n.ssh_keys)?;
    let pw = n.password.as_ref().map(|p| p.0.as_str()).filter(|p| !p.is_empty());
    if let Some(p) = pw {
        if !valid_password(p) {
            bail!("the password can't contain line breaks");
        }
    }
    if pw.is_none() && keys.is_empty() {
        bail!("set a password or an SSH key, or you won't be able to log in");
    }
    let mac = random_mac()?;
    let netcfg = network_config(&n, &mac)?;
    let hash = match pw {
        Some(p) => Some(hash_password(p, st.mock.is_some()).await?),
        None => None,
    };
    let no_ipv6 = netcfg.as_ref().is_some_and(|c| c.1);
    let mut eth0 = nic(&n.network)?;
    let mut body = json!({
        "name": n.name,
        "type": "virtual-machine",
        "source": {"type": "image", "mode": "pull", "server": IMAGES, "protocol": "simplestreams", "alias": n.image},
        "profiles": ["default"],
        "config": {
            "limits.cpu": n.cpus.to_string(),
            "limits.memory": format!("{}GiB", n.memory_gib),
            "boot.autostart": n.autostart.to_string(),
            "cloud-init.user-data": user_data(&n.user, hash.as_deref(), &keys, no_ipv6),
        },
        "devices": {
            "root": {"type": "disk", "path": "/", "pool": n.pool, "size": format!("{}GiB", n.disk_gib)},
        },
    });
    if let Some((cfg, _)) = netcfg {
        body["config"]["cloud-init.network-config"] = json!(cfg);
        eth0["hwaddr"] = json!(mac);
    }
    body["devices"]["eth0"] = eth0;
    {
        let mut c = st.creating.lock().unwrap();
        c.retain(|x| x.name != n.name);
        c.push(VmCreating { name: n.name.clone(), image: n.image.clone(), progress: "Starting the download…".into(), error: None, started: now() });
    }
    let (name, start) = (n.name.clone(), n.start);
    tokio::spawn(async move {
        let r = match &st.mock {
            Some(m) => crate::mock_incus::create(st, m, &name, &body, start).await,
            None => create_real(st, &name, &body, start).await,
        };
        let mut c = st.creating.lock().unwrap();
        match r {
            Ok(()) => c.retain(|x| x.name != name),
            Err(e) => {
                warn!(%name, "VM create failed: {e:#}");
                if let Some(x) = c.iter_mut().find(|x| x.name == name) {
                    x.error = Some(format!("{e:#}"));
                }
            }
        }
    });
    Ok(format!("Creating {}: downloading the image first", n.name))
}

pub fn set_progress(st: &State, name: &str, p: &str) {
    if let Some(x) = st.creating.lock().unwrap().iter_mut().find(|x| x.name == name) {
        x.progress = p.to_string();
    }
}

async fn create_real(st: &State, name: &str, body: &Value, start: bool) -> Result<()> {
    let v = api("POST", "/1.0/instances", Some(body), Duration::from_secs(60)).await?;
    let op = s(&v["operation"]);
    let t0 = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let m = get(&op).await?;
        let md = &m["metadata"];
        let p = ["download_progress", "create_instance_from_image_unpack_progress", "progress"]
            .iter()
            .find_map(|k| md[*k].as_str().filter(|x| !x.is_empty()).map(str::to_string));
        if let Some(p) = p {
            set_progress(st, name, &p);
        }
        match m["status"].as_str() {
            Some("Success") => break,
            Some("Failure") | Some("Cancelled") => bail!("{}", m["err"].as_str().unwrap_or("creating the VM failed")),
            _ if t0.elapsed() > Duration::from_secs(3 * 3600) => bail!("gave up after 3 hours"),
            _ => {}
        }
    }
    info!(%name, "VM created");
    if start {
        set_progress(st, name, "Starting");
        run("PUT", &format!("/1.0/instances/{}/state", enc(name)), Some(&json!({"action": "start", "timeout": -1})), 120).await?;
    }
    Ok(())
}

pub fn dismiss(st: &State, name: &str) {
    st.creating.lock().unwrap().retain(|x| x.name != name || x.error.is_none());
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------- actions ----------

fn check_name(name: &str) -> Result<()> {
    if !vm_name(name) {
        bail!("invalid VM name");
    }
    Ok(())
}

pub async fn action(st: &State, name: &str, a: VmAction) -> Result<String> {
    check_name(name)?;
    if let Some(m) = &st.mock {
        return m.lock().unwrap().action(name, a);
    }
    let (verb, force) = match a {
        VmAction::Start => ("start", false),
        VmAction::Stop => ("stop", false),
        VmAction::Restart => ("restart", false),
        VmAction::ForceStop => ("stop", true),
    };
    let r = run("PUT", &format!("/1.0/instances/{}/state", enc(name)), Some(&json!({"action": verb, "timeout": 60, "force": force})), 120).await;
    if let Err(e) = r {
        if verb != "start" && !force && format!("{e:#}").contains("timed out") {
            bail!("{name} didn't shut down within a minute; use Force stop");
        }
        return Err(e);
    }
    Ok(match a {
        VmAction::Start => format!("{name} started"),
        VmAction::Stop | VmAction::ForceStop => format!("{name} stopped"),
        VmAction::Restart => format!("{name} restarted"),
    })
}

pub async fn delete(st: &State, name: &str) -> Result<String> {
    check_name(name)?;
    if let Some(m) = &st.mock {
        return m.lock().unwrap().delete(name);
    }
    let v = get(&format!("/1.0/instances/{}", enc(name))).await?;
    if v["status"] != "Stopped" {
        run("PUT", &format!("/1.0/instances/{}/state", enc(name)), Some(&json!({"action": "stop", "timeout": 30, "force": true})), 90).await?;
    }
    run("DELETE", &format!("/1.0/instances/{}", enc(name)), None, 600).await?;
    Ok(format!("Deleted {name} and its disks"))
}

pub async fn snapshot(st: &State, name: &str, op: VmSnapshotOp, snap: &str) -> Result<String> {
    check_name(name)?;
    if !vm_name(snap) {
        bail!("snapshot names: letters, digits and - , starting with a letter");
    }
    if let Some(m) = &st.mock {
        return m.lock().unwrap().snapshot(name, op, snap);
    }
    let base = format!("/1.0/instances/{}", enc(name));
    match op {
        VmSnapshotOp::Create => {
            run("POST", &format!("{base}/snapshots"), Some(&json!({"name": snap})), 3600).await?;
            Ok(format!("Snapshot {snap} of {name} taken"))
        }
        VmSnapshotOp::Restore => {
            run("PUT", &base, Some(&json!({"restore": snap})), 3600).await?;
            Ok(format!("{name} restored to {snap}"))
        }
        VmSnapshotOp::Delete => {
            run("DELETE", &format!("{base}/snapshots/{snap}"), None, 600).await?;
            Ok(format!("Snapshot {snap} deleted"))
        }
    }
}

/// "20GiB" / "21474836480" → bytes.
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let split = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
    let (n, unit) = s.split_at(split);
    let n: f64 = n.parse().ok()?;
    let mul: u64 = match unit.trim() {
        "" | "B" => 1,
        "kB" | "KB" => 1000,
        "MB" => 1000_000,
        "GB" => 1000_000_000,
        "TB" => 1000_000_000_000,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        "TiB" => 1 << 40,
        _ => return None,
    };
    Some((n * mul as f64) as u64)
}

pub async fn set_limits(st: &State, sw: &'static software::State, name: &str, l: VmLimits) -> Result<String> {
    check_name(name)?;
    let cpus = host_cpus();
    let mem = (host_memory() / (1 << 30)).max(1) as u32;
    if st.mock.is_none() && (l.cpus == 0 || l.cpus > cpus) {
        bail!("CPUs: 1 to {cpus}");
    }
    if st.mock.is_none() && (l.memory_gib == 0 || l.memory_gib > mem) {
        bail!("memory: 1 to {mem} GiB");
    }
    let _ = sw;
    if let Some(m) = &st.mock {
        return m.lock().unwrap().limits(name, &l);
    }
    let path = format!("/1.0/instances/{}", enc(name));
    let v = get(&path).await?;
    let running = v["status"] == "Running";
    let mut cfg = v["config"].clone();
    let cpu_mem_changed = cfg["limits.cpu"] != json!(l.cpus.to_string()) || cfg["limits.memory"] != json!(format!("{}GiB", l.memory_gib));
    if running && cpu_mem_changed {
        bail!("stop {name} first to change its CPUs or memory");
    }
    cfg["limits.cpu"] = json!(l.cpus.to_string());
    cfg["limits.memory"] = json!(format!("{}GiB", l.memory_gib));
    cfg["boot.autostart"] = json!(l.autostart.to_string());
    let mut devices = v["devices"].clone();
    if l.disk_gib > 0 {
        let mut root = v["expanded_devices"]["root"].clone();
        let cur = root["size"].as_str().and_then(parse_size).unwrap_or(0);
        let want = (l.disk_gib as u64) << 30;
        if cur > 0 && want < cur {
            bail!("disks can only grow (it's {} GiB now)", cur >> 30);
        }
        if want != cur {
            root["size"] = json!(format!("{}GiB", l.disk_gib));
            devices["root"] = root;
        }
    }
    let body = json!({
        "architecture": v["architecture"],
        "config": cfg,
        "devices": devices,
        "ephemeral": v["ephemeral"],
        "profiles": v["profiles"],
        "stateful": v["stateful"],
        "description": v["description"],
    });
    run("PUT", &path, Some(&body), 300).await?;
    Ok(format!("Saved {name}"))
}

// ---------- shell and console ----------

type Ws = tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>;

/// A shell or the serial console: Incus's data and control websockets, or the mock shell.
pub enum Term {
    Real { data: Ws, control: Ws, op: String },
    Mock(crate::mock_docker::MockShell),
}

async fn ws(path: &str) -> Result<Ws> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let io = tokio::net::UnixStream::connect(SOCKET).await.context("can't reach Incus")?;
    let req = format!("ws://incus{path}").into_client_request()?;
    let (w, _) = tokio_tungstenite::client_async(req, io).await.context("Incus refused the terminal connection")?;
    Ok(w)
}

pub async fn attach(st: &State, name: &str, kind: VmTerm, cols: u16, rows: u16) -> Result<Term> {
    check_name(name)?;
    if let Some(m) = &st.mock {
        let running = m.lock().unwrap().is_running(name);
        if !running {
            bail!("{name} isn't running");
        }
        return Ok(Term::Mock(crate::mock_docker::MockShell::new(name, name)));
    }
    let path = format!("/1.0/instances/{}", enc(name));
    let v = match kind {
        VmTerm::Shell => {
            api(
                "POST",
                &format!("{path}/exec"),
                Some(&json!({
                    "command": ["su", "-l"],
                    "environment": {"TERM": "xterm-256color", "HOME": "/root", "USER": "root", "LANG": "C.UTF-8"},
                    "interactive": true,
                    "wait-for-websocket": true,
                    "width": cols,
                    "height": rows,
                })),
                Duration::from_secs(30),
            )
            .await
            .map_err(|e| {
                let m = format!("{e:#}");
                if m.contains("agent") { anyhow::anyhow!("{m}. The guest agent isn't answering yet (still booting?); the Console tab works without it.") } else { e }
            })?
        }
        VmTerm::Console => api("POST", &format!("{path}/console"), Some(&json!({"type": "console", "width": cols, "height": rows})), Duration::from_secs(30)).await?,
    };
    let op = s(&v["operation"]);
    let fds = &v["metadata"]["metadata"]["fds"];
    let (Some(d), Some(c)) = (fds["0"].as_str(), fds["control"].as_str()) else {
        bail!("Incus didn't return the terminal's websockets");
    };
    let control = ws(&format!("{op}/websocket?secret={c}")).await?;
    let data = ws(&format!("{op}/websocket?secret={d}")).await?;
    Ok(Term::Real { data, control, op })
}

pub fn resize_msg(cols: u16, rows: u16) -> String {
    json!({"command": "window-resize", "args": {"width": cols.to_string(), "height": rows.to_string()}}).to_string()
}

/// The shell's exit code, once it ended.
pub async fn exit_code(op: &str) -> Option<i64> {
    let m = api("GET", &format!("{op}/wait?timeout=3"), None, Duration::from_secs(8)).await.ok()?;
    m["metadata"]["metadata"]["return"].as_i64()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(v4: VmIpMode, a4: &str, g4: &str, v6: VmIpMode, a6: &str, g6: &str, dns: &str) -> NewVm {
        NewVm { ipv4: v4, ipv4_address: a4.into(), ipv4_gateway: g4.into(), ipv6: v6, ipv6_address: a6.into(), ipv6_gateway: g6.into(), dns: dns.into(), ..Default::default() }
    }

    #[test]
    fn network_config_cases() {
        use VmIpMode::*;
        let mac = "10:66:6a:01:02:03";
        let cfg = |n: NewVm| network_config(&n, mac);
        let parse = |c: (String, bool)| (serde_json::from_str::<Value>(&c.0).unwrap()["ethernets"]["lan"].clone(), c.1);
        // All automatic: leave the image's own setup alone.
        assert!(cfg(net(Auto, "", "", Auto, "", "", "")).unwrap().is_none());
        // Manual IPv4, IPv6 off.
        let (e, off) = parse(cfg(net(Manual, "192.0.2.50/24", "192.0.2.1", Off, "", "", "192.0.2.1, 198.51.100.53")).unwrap().unwrap());
        assert!(off);
        assert_eq!(e["match"]["macaddress"], mac);
        assert_eq!(e["dhcp4"], false);
        assert_eq!(e["dhcp6"], false);
        assert_eq!(e["accept-ra"], false);
        assert_eq!(e["link-local"], json!([]));
        assert_eq!(e["addresses"], json!(["192.0.2.50/24"]));
        assert_eq!(e["routes"], json!([{"to": "0.0.0.0/0", "via": "192.0.2.1"}]));
        assert_eq!(e["nameservers"]["addresses"], json!(["192.0.2.1", "198.51.100.53"]));
        // DHCP with manual IPv6 and a link-local gateway.
        let (e, off) = parse(cfg(net(Auto, "", "", Manual, "2001:db8::50/64", "fe80::1", "")).unwrap().unwrap());
        assert!(!off);
        assert_eq!(e["dhcp4"], true);
        assert_eq!(e["addresses"], json!(["2001:db8::50/64"]));
        assert_eq!(e["routes"], json!([{"to": "::/0", "via": "fe80::1"}]));
        assert!(e.get("link-local").is_none());
        // Only DNS changed.
        let (e, _) = parse(cfg(net(Auto, "", "", Auto, "", "", "2001:db8::53")).unwrap().unwrap());
        assert_eq!(e["dhcp4"], true);
        assert_eq!(e["dhcp6"], true);
        assert!(e.get("accept-ra").is_none());
        // Refused.
        for (n, why) in [
            (net(Manual, "192.0.2.50", "", Auto, "", "", ""), "prefix"),
            (net(Manual, "192.0.2.0/24", "", Auto, "", "", ""), "network"),
            (net(Manual, "192.0.2.255/24", "", Auto, "", "", ""), "broadcast"),
            (net(Manual, "192.0.2.50/24", "198.51.100.1", Auto, "", "", ""), "isn't another"),
            (net(Manual, "192.0.2.50/24", "192.0.2.50", Auto, "", "", ""), "isn't another"),
            (net(Auto, "", "", Manual, "2001:db8::50/64", "2001:db9::1", ""), "isn't in"),
            (net(Off, "", "", Off, "", "", ""), "no network"),
            (net(Manual, "192.0.2.50/24", "", Off, "", "", "192.0.2.1"), "gateway and a DNS"),
            (net(Manual, "192.0.2.50/24", "192.0.2.1", Off, "", "", ""), "gateway and a DNS"),
            (net(Manual, "192.0.2.50/24", "192.0.2.1", Off, "", "", "2001:db8::53"), "IPv6 is off"),
            (net(Auto, "", "", Auto, "", "", "dns.example"), "isn't an IP"),
        ] {
            let e = cfg(n).unwrap_err().to_string();
            assert!(e.contains(why), "{why}: {e}");
        }
        // A /31 point-to-point address is fine.
        assert!(cfg(net(Manual, "192.0.2.0/31", "192.0.2.1", Auto, "", "", "")).is_ok());
    }

    #[test]
    fn no_ipv6_user_data() {
        let u = user_data("u", None, &["ssh-ed25519 AAAA k".into()], true);
        let v: Value = serde_json::from_str(u.strip_prefix("#cloud-config\n").unwrap()).unwrap();
        assert_eq!(v["write_files"][0]["path"], NO_IPV6_SYSCTL);
        assert!(v["runcmd"][0].as_str().unwrap().starts_with("sysctl"));
        assert!(random_mac().unwrap().starts_with("10:66:6a:"));
    }

    #[test]
    fn creating_vm_shows_once() {
        let vm = |n: &str| Vm { name: n.into(), ..Default::default() };
        let mk = |n: &str, err: Option<&str>| VmCreating { name: n.into(), image: String::new(), progress: String::new(), error: err.map(Into::into), started: 0 };
        let mut o = VmOverview { instances: vec![vm("a"), vm("new"), vm("bad")], creating: vec![mk("new", None), mk("bad", Some("x"))], ..Default::default() };
        hide_in_progress(&mut o);
        let names: Vec<&str> = o.instances.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["a", "bad"]);
    }

    #[test]
    fn streams_catalog() {
        let v = json!({"products": {
            "ubuntu:noble:amd64:cloud": {"aliases": "ubuntu/noble/cloud,ubuntu/24.04/cloud", "arch": "amd64", "os": "Ubuntu", "release": "noble", "release_title": "noble", "variant": "cloud",
                "versions": {"20261127_07:42": {"items": {"disk.qcow2": {"ftype": "disk-kvm.img", "size": 300}}}, "20261128_07:42": {"items": {"root.tar.xz": {"ftype": "root.tar.xz", "size": 9}, "disk.qcow2": {"ftype": "disk-kvm.img", "size": 310}}}}},
            "ubuntu:noble:amd64:default": {"aliases": "ubuntu/24.04", "arch": "amd64", "os": "Ubuntu", "release": "noble", "variant": "default", "versions": {"1": {"items": {"disk.qcow2": {"ftype": "disk-kvm.img", "size": 1}}}}},
            "debian:trixie:amd64:cloud": {"aliases": "debian/trixie/cloud,debian/13/cloud", "arch": "amd64", "os": "Debian", "release": "trixie", "release_title": "trixie", "variant": "cloud", "versions": {"1": {"items": {"disk.qcow2": {"ftype": "disk-kvm.img", "size": 200}}}}},
            "alpine:3.22:amd64:cloud": {"aliases": "alpine/3.22/cloud", "arch": "amd64", "os": "Alpine", "release": "3.22", "variant": "cloud", "versions": {"1": {"items": {"incus.tar.xz": {"ftype": "incus.tar.xz", "size": 2}}}}},
            "ubuntu:noble:arm64:cloud": {"aliases": "ubuntu/24.04/cloud/arm64", "arch": "arm64", "os": "Ubuntu", "release": "noble", "variant": "cloud", "versions": {"1": {"items": {"disk.qcow2": {"ftype": "disk-kvm.img", "size": 1}}}}},
        }});
        let imgs = parse_streams(&v, "amd64");
        let aliases: Vec<&str> = imgs.iter().map(|i| i.alias.as_str()).collect();
        assert_eq!(aliases, ["debian/13/cloud", "ubuntu/24.04/cloud"], "containers-only and other arches dropped");
        assert_eq!((imgs[1].description.as_str(), imgs[1].size), ("Ubuntu 24.04 (noble)", 310));
        assert_eq!(imgs[0].release, "13 (trixie)");
    }

    #[test]
    fn cloud_init() {
        let u = user_data("georgi", Some("$6$x$y"), &["ssh-ed25519 AAAA me@mac".into()], false);
        assert!(u.starts_with("#cloud-config\n"));
        let v: Value = serde_json::from_str(u.lines().nth(1).unwrap()).unwrap();
        assert_eq!(v["users"][0]["name"], "georgi");
        assert_eq!(v["users"][0]["lock_passwd"], false);
        assert_eq!(v["ssh_pwauth"], true);
        assert_eq!(v["packages"][0], "openssh-server");
        assert!(check_keys("ssh-ed25519 AAAA x\n\n# c\necdsa-sha2-nistp256 AAA y").unwrap().len() == 2);
        assert!(check_keys("hello").is_err());
    }

    #[test]
    fn nics_and_sizes() {
        assert_eq!(nic("macvlan:enp1s0").unwrap()["nictype"], "macvlan");
        assert!(nic("bridge:br0").is_err());
        assert!(nic("macvlan:enp1s0; rm").is_err());
        assert!(nic("x:y").is_err());
        assert_eq!(parse_size("20GiB"), Some(20 << 30));
        assert_eq!(parse_size("10GB"), Some(10_000_000_000));
        assert!(check_storage("/Alpha/vms").is_ok());
        assert!(check_storage("/etc").is_err());
        assert!(check_storage("/a b").is_err());
        let p = preseed(Some("/Alpha/vms"));
        assert_eq!(p["storage_pools"][0]["config"]["source"], "/Alpha/vms");
        assert!(p.get("networks").is_none(), "no NAT network");
    }

    #[test]
    fn host_nets() {
        let root = std::env::temp_dir().join(format!("sm-net-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (n, kind) in [("enp1s0", "dev"), ("wlp2s0", "wifi"), ("docker0", "bridge"), ("br0", "bridge"), ("enp9s0", "down")] {
            let d = root.join(n);
            std::fs::create_dir_all(&d).unwrap();
            match kind {
                "bridge" => std::fs::create_dir_all(d.join("bridge")).unwrap(),
                _ => {
                    std::fs::create_dir_all(d.join("device")).unwrap();
                    if kind == "wifi" {
                        std::fs::create_dir_all(d.join("wireless")).unwrap();
                    }
                    std::fs::write(d.join("operstate"), if kind == "down" { "down\n" } else { "up\n" }).unwrap();
                }
            }
        }
        let route = "Iface\tDestination\tGateway\nenp9s1\t0000000A\t00000000\nenp9s1\t00000000\t0100000A\n";
        std::fs::create_dir_all(root.join("enp9s1/device")).unwrap();
        std::fs::write(root.join("enp9s1/operstate"), "up\n").unwrap();
        let ids: Vec<String> = host_networks(&root, route).into_iter().map(|n| n.id).collect();
        assert_eq!(ids, ["macvlan:enp9s1", "macvlan:enp1s0"], "default-route adapter first; no Wi-Fi, bridges or down links");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn instance_json() {
        let v = json!({
            "name": "web", "status": "Running", "type": "virtual-machine", "created_at": "2026-11-29T10:00:00Z",
            "config": {"image.os": "Ubuntu", "image.release": "noble", "limits.cpu": "2", "limits.memory": "4GiB", "boot.autostart": "true"},
            "expanded_devices": {"root": {"type": "disk", "path": "/", "pool": "default", "size": "20GiB"}, "eth0": {"type": "nic", "nictype": "macvlan", "parent": "enp1s0"}},
            "state": {"processes": 42, "memory": {"usage": 1073741824u64}, "network": {
                "lo": {"addresses": [{"family": "inet", "address": "127.0.0.1", "scope": "local"}]},
                "enp5s0": {"addresses": [{"family": "inet6", "address": "2600::5", "scope": "global"}, {"family": "inet", "address": "10.0.0.77", "scope": "global"}, {"family": "inet6", "address": "fe80::1", "scope": "link"}]}}},
            "snapshots": [{"name": "before-upgrade", "created_at": "2026-11-29T11:00:00Z"}],
        });
        let vm = to_vm(&v);
        assert_eq!(vm.addresses, ["10.0.0.77", "2600::5"]);
        assert_eq!((vm.network.as_str(), vm.disk.as_str(), vm.image.as_str()), ("LAN via enp1s0", "20GiB", "Ubuntu noble"));
        assert!(vm.agent && vm.autostart);
        assert_eq!(vm.snapshots[0].name, "before-upgrade");
    }
}

#[cfg(test)]
mod real_catalog {
    /// Run against a downloaded index: SM_STREAMS=/path/images.json cargo test real_catalog -- --nocapture
    #[test]
    fn parses_downloaded_index() {
        let Ok(path) = std::env::var("SM_STREAMS") else { return };
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let imgs = super::parse_streams(&v, "amd64");
        for i in &imgs {
            println!("{:<12} {:<22} {:<32} {} MB", i.os, i.release, i.alias, i.size >> 20);
        }
        assert!(imgs.len() > 10);
    }
}
