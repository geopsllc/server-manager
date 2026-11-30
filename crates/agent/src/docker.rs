//! Docker, spoken to directly over /var/run/docker.sock (plain HTTP/1.1, JSON).
//! Containers, logs, images, volumes, in-place recreate (update) with rollback,
//! and Watchtower. In mock mode a fake engine answers the same API, so all of
//! the logic here runs unchanged in development.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use proto::{
    Container, ContainerDetail, ContainerMount, ContainerOp, DockerEngine, DockerImage,
    DockerOverview, DockerVolume, InstallStatus, LogLine, PortMap, Watchtower, WatchtowerRun,
    WatchtowerSettings, WatchtowerUpdate,
};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const SOCKET: &str = "/var/run/docker.sock";
const WT_LABEL: &str = "com.centurylinklabs.watchtower.enable";
const OLD_SUFFIX: &str = "-sm-old";

pub enum Engine {
    Real(String),
    Mock(Mutex<crate::mock_docker::Fake>),
}

#[derive(Debug)]
pub struct Resp {
    pub status: u16,
    pub body: Vec<u8>,
}

/// State the agent keeps between calls.
#[derive(Default)]
pub struct State {
    /// Last CPU sample per container: (when, usage µs).
    cpu: Mutex<HashMap<String, (Instant, u64)>>,
    /// Output of "Run now" (Watchtower --run-once); None while it runs.
    pub run_now: Mutex<Option<Option<Vec<u8>>>>,
    /// Where "Run now" output is kept (it isn't in the container's own log), so
    /// those runs still show after the agent restarts.
    pub run_log: std::sync::OnceLock<std::path::PathBuf>,
    /// Docker install started from the UI.
    pub install: Mutex<Option<InstallStatus>>,
}

// ---------------- HTTP over the Unix socket ----------------

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

pub fn parse_http(buf: &[u8]) -> Result<Resp> {
    let end = find(buf, b"\r\n\r\n").context("bad HTTP response from Docker")?;
    let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
    let status = head
        .split_whitespace()
        .nth(1)
        .context("bad status line")?
        .parse()?;
    let raw = &buf[end + 4..];
    let chunked = head
        .lines()
        .any(|l| l.starts_with("transfer-encoding:") && l.contains("chunked"));
    Ok(Resp {
        status,
        body: if chunked { dechunk(raw)? } else { raw.to_vec() },
    })
}

fn dechunk(mut raw: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![];
    while let Some(i) = find(raw, b"\r\n") {
        let size = usize::from_str_radix(
            String::from_utf8_lossy(&raw[..i])
                .split(';')
                .next()
                .unwrap_or("")
                .trim(),
            16,
        )?;
        raw = &raw[i + 2..];
        if size == 0 {
            break;
        }
        let n = size.min(raw.len());
        out.extend_from_slice(&raw[..n]);
        raw = raw.get(size + 2..).unwrap_or(&[]);
    }
    Ok(out)
}

/// One HTTP/1.1 request over a Unix socket (Docker, Incus); `what` names the service in errors.
pub async fn unix_http(
    sock: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout: Duration,
    what: &str,
) -> Result<Resp> {
    let fut = async {
        let mut s = tokio::net::UnixStream::connect(sock)
            .await
            .with_context(|| format!("can't reach {what} (is it installed and running?)"))?;
        let b = body
            .map(serde_json::to_vec)
            .transpose()?
            .unwrap_or_default();
        let ct = if body.is_some() {
            "Content-Type: application/json\r\n"
        } else {
            ""
        };
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: docker\r\nUser-Agent: server-manager\r\nConnection: close\r\n{ct}Content-Length: {}\r\n\r\n",
            b.len()
        );
        s.write_all(head.as_bytes()).await?;
        s.write_all(&b).await?;
        let mut buf = vec![];
        s.read_to_end(&mut buf).await?;
        parse_http(&buf)
    };
    tokio::time::timeout(timeout, fut)
        .await
        .with_context(|| format!("{what} didn't answer in time"))?
}

impl Engine {
    pub async fn req(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Resp> {
        match self {
            Engine::Mock(f) => Ok(f.lock().unwrap().handle(method, path, body)),
            Engine::Real(sock) => unix_http(sock, method, path, body, timeout, "Docker").await,
        }
    }

    async fn call_t(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Vec<u8>> {
        let r = self.req(method, path, body, timeout).await?;
        if r.status >= 400 {
            let msg = serde_json::from_slice::<Value>(&r.body)
                .ok()
                .and_then(|v| v["message"].as_str().map(str::to_string));
            bail!(
                "{}",
                msg.unwrap_or_else(|| format!("Docker returned HTTP {}", r.status))
            );
        }
        Ok(r.body)
    }

    async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Vec<u8>> {
        self.call_t(method, path, body, Duration::from_secs(60))
            .await
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        Ok(serde_json::from_slice(
            &self.call("GET", path, None).await?,
        )?)
    }

    async fn post(&self, path: &str, body: Option<&Value>) -> Result<Value> {
        let b = self.call("POST", path, body).await?;
        Ok(serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    /// For slow operations (pruning many images deletes every layer on disk).
    async fn post_long(&self, path: &str) -> Result<Value> {
        let b = self.call_t("POST", path, None, Duration::from_secs(1800)).await?;
        Ok(serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    async fn delete(&self, path: &str) -> Result<Value> {
        let b = self.call("DELETE", path, None).await?;
        Ok(serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    fn is_mock(&self) -> bool {
        matches!(self, Engine::Mock(_))
    }
}

// ---------------- helpers ----------------

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn name_of(c: &Value) -> String {
    s(&c["Name"]).trim_start_matches('/').to_string()
}

fn is_anon(name: &str) -> bool {
    name.len() == 64 && name.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn short(id: &str) -> String {
    id.trim_start_matches("sha256:").chars().take(12).collect()
}

pub fn image_path(image: &str) -> String {
    format!("/images/{image}/json")
}

/// "repo:tag" split (the tag is after the last ':' that follows the last '/').
pub fn split_ref(r: &str) -> (String, String) {
    let slash = r.rfind('/').map(|i| i + 1).unwrap_or(0);
    match r[slash..].rfind(':') {
        Some(i) => (r[..slash + i].to_string(), r[slash + i + 1..].to_string()),
        None => (r.to_string(), "latest".into()),
    }
}

pub fn label<'a>(c: &'a Value, k: &str) -> Option<&'a str> {
    c["Config"]["Labels"][k].as_str()
}

// ---------------- CPU / memory from cgroups ----------------

fn read_u64(p: &str) -> Option<u64> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

fn stat_field(p: &str, key: &str) -> Option<u64> {
    std::fs::read_to_string(p)
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix(key)?.trim().parse().ok())
}

impl State {
    fn usage(&self, id: &str, pid: Option<u32>, mock: bool) -> (Option<f64>, Option<u64>) {
        if mock {
            let h = id
                .bytes()
                .fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64));
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                / 5;
            return (
                Some(((h ^ t.wrapping_mul(2654435761)) % 400) as f64 / 10.0),
                Some((h % 1800 + 60) << 20),
            );
        }
        // Docker's own cgroup names; otherwise (Podman) the cgroup of the
        // container's first process.
        let own = pid.and_then(|p| {
            let c = std::fs::read_to_string(format!("/proc/{p}/cgroup")).ok()?;
            c.lines().find_map(|l| l.strip_prefix("0::")).map(|p| format!("/sys/fs/cgroup{}", p.trim()))
        });
        let base = [
            format!("/sys/fs/cgroup/system.slice/docker-{id}.scope"),
            format!("/sys/fs/cgroup/docker/{id}"),
        ]
        .into_iter()
        .chain(own)
        .find(|p| std::path::Path::new(p).exists());
        let Some(base) = base else {
            return (None, None);
        };
        // Like `docker stats`: memory.current minus reclaimable page cache.
        let mem = read_u64(&format!("{base}/memory.current")).map(|m| {
            m.saturating_sub(
                stat_field(&format!("{base}/memory.stat"), "inactive_file ").unwrap_or(0),
            )
        });
        let cpu = stat_field(&format!("{base}/cpu.stat"), "usage_usec ").and_then(|u| {
            let now = Instant::now();
            let prev = self.cpu.lock().unwrap().insert(id.to_string(), (now, u));
            let (t, p) = prev?;
            let wall = now.duration_since(t).as_micros() as f64;
            (wall > 0.0).then(|| (u.saturating_sub(p) as f64 / wall * 100.0 * 10.0).round() / 10.0)
        });
        (cpu, mem)
    }
}

// ---------------- overview ----------------

pub fn installed(e: &Engine) -> bool {
    match e {
        Engine::Mock(f) => f.lock().unwrap().installed,
        Engine::Real(_) => [
            "/usr/bin/dockerd",
            "/usr/sbin/dockerd",
            "/usr/local/bin/dockerd",
        ]
        .iter()
        .any(|p| std::path::Path::new(p).exists()),
    }
}

pub async fn overview(e: &Engine, st: &State) -> DockerOverview {
    let mut o = match overview_inner(e, st).await {
        Ok(o) => o,
        Err(err) => DockerOverview {
            error: Some(format!("{err:#}")),
            ..Default::default()
        },
    };
    o.installed = o.engine.is_some() || installed(e);
    o.install = st.install.lock().unwrap().clone();
    o
}

async fn inspect_all(e: &Engine) -> Result<(Vec<Value>, Vec<Value>)> {
    let list = e.get("/containers/json?all=1").await?;
    let list = list.as_array().cloned().unwrap_or_default();
    let mut out = vec![];
    for c in &list {
        if let Ok(i) = e.get(&format!("/containers/{}/json", s(&c["Id"]))).await {
            out.push(i);
        }
    }
    Ok((list, out))
}

async fn overview_inner(e: &Engine, st: &State) -> Result<DockerOverview> {
    let ver = e.get("/version").await?;
    let info = e.get("/info").await?;
    let (list, all) = inspect_all(e).await?;
    let wt_c = all.iter().find(|c| is_watchtower(c));
    let wt = match wt_c {
        Some(c) => Some(watchtower(e, c, st).await),
        None => None,
    };
    // Which local image each tag points at now.
    let mut tags: HashMap<String, Option<String>> = HashMap::new();
    let mut containers = vec![];
    for c in &all {
        let id = s(&c["Id"]);
        let summary = list
            .iter()
            .find(|x| s(&x["Id"]) == id)
            .cloned()
            .unwrap_or(Value::Null);
        let image = s(&c["Config"]["Image"]);
        let pinned = image.contains("@sha256:");
        if !tags.contains_key(&image) {
            let cur = if pinned {
                None
            } else {
                e.get(&image_path(&image)).await.ok().map(|i| s(&i["Id"]))
            };
            tags.insert(image.clone(), cur);
        }
        let image_id = s(&c["Image"]);
        let update_ready = tags[&image].as_ref().is_some_and(|t| *t != image_id);
        let running = c["State"]["Running"].as_bool().unwrap_or(false);
        let (cpu_pct, mem_bytes) = if running {
            st.usage(&id, c["State"]["Pid"].as_u64().filter(|&p| p > 0).map(|p| p as u32), e.is_mock())
        } else {
            (None, None)
        };
        let mut ports: Vec<PortMap> = vec![];
        for p in summary["Ports"].as_array().into_iter().flatten() {
            let Some(host) = p["PublicPort"].as_u64() else {
                continue;
            };
            let pm = PortMap {
                ip: s(&p["IP"]),
                host: host as u16,
                container: p["PrivatePort"].as_u64().unwrap_or(0) as u16,
                proto: s(&p["Type"]),
            };
            // The same mapping is listed once for IPv4 and once for IPv6.
            if !ports
                .iter()
                .any(|x| x.host == pm.host && x.proto == pm.proto)
            {
                ports.push(pm);
            }
        }
        ports.sort_by_key(|p| p.host);
        let mut networks: Vec<String> = c["NetworkSettings"]["Networks"]
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        if networks.is_empty() {
            networks.push(s(&c["HostConfig"]["NetworkMode"]));
        }
        let veths = match c["State"]["Pid"].as_i64() {
            Some(pid) if running && pid > 0 && !networks.iter().any(|n| n == "host") => host_veths(pid as u32),
            _ => vec![],
        };
        containers.push(Container {
            name: name_of(c),
            image,
            image_id,
            state: s(&c["State"]["Status"]),
            status: s(&summary["Status"]),
            health: c["State"]["Health"]["Status"].as_str().map(str::to_string),
            created: summary["Created"].as_i64().unwrap_or(0),
            ports,
            restart: s(&c["HostConfig"]["RestartPolicy"]["Name"]),
            networks,
            cpu_pct,
            mem_bytes,
            update_ready,
            pinned,
            // Podman under systemd: its own auto-update label; else Watchtower.
            auto_update: match label(c, "PODMAN_SYSTEMD_UNIT") {
                Some(_) => Some(matches!(label(c, "io.containers.autoupdate"), Some("registry" | "local"))),
                None => wt.as_ref().map(|w| watched(w, c)),
            },
            unit: label(c, "PODMAN_SYSTEMD_UNIT").map(str::to_string),
            is_watchtower: wt_c.is_some_and(|w| s(&w["Id"]) == id),
            compose_project: label(c, "com.docker.compose.project").map(str::to_string),
            veths,
            id,
        });
    }
    containers.sort_by(|a, b| {
        (a.state != "running", a.name.to_lowercase())
            .cmp(&(b.state != "running", b.name.to_lowercase()))
    });
    Ok(DockerOverview {
        engine: Some(DockerEngine {
            version: s(&ver["Version"]),
            api_version: s(&ver["ApiVersion"]),
            storage_driver: s(&info["Driver"]),
            root_dir: s(&info["DockerRootDir"]),
            images: info["Images"].as_u64().unwrap_or(0) as u32,
        }),
        error: None,
        containers,
        watchtower: wt,
        bridges: bridges(e).await,
        ..Default::default()
    })
}

/// The host ends of a container's veth pairs: each interface inside the
/// container's network namespace links (iflink) to a host ifindex.
fn host_veths(pid: u32) -> Vec<String> {
    let inner = std::path::PathBuf::from(format!("/proc/{pid}/root/sys/class/net"));
    let peers: Vec<String> = std::fs::read_dir(&inner)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name() != "lo")
        .filter_map(|e| std::fs::read_to_string(e.path().join("iflink")).ok())
        .map(|s| s.trim().to_string())
        .collect();
    let mut out: Vec<String> = std::fs::read_dir("/sys/class/net")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let idx = std::fs::read_to_string(e.path().join("ifindex")).ok()?;
            (name.starts_with("veth") && peers.contains(&idx.trim().to_string())).then_some(name)
        })
        .collect();
    out.sort();
    out
}

/// Bridge interface name → Docker network name.
async fn bridges(e: &Engine) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let Ok(nets) = e.get("/networks").await else { return out };
    for n in nets.as_array().into_iter().flatten() {
        if n["Driver"] != "bridge" {
            continue;
        }
        let name = s(&n["Name"]);
        let iface = n["Options"]["com.docker.network.bridge.name"].as_str().map(str::to_string).unwrap_or_else(|| format!("br-{}", s(&n["Id"]).chars().take(12).collect::<String>()));
        out.insert(iface, name);
    }
    out
}

// ---------------- detail, logs, actions ----------------

pub async fn inspect(e: &Engine, id: &str) -> Result<Value> {
    e.get(&format!("/containers/{id}/json"))
        .await
        .with_context(|| format!("container {id}"))
}

/// Config with the image's own defaults removed: what the user actually set.
fn user_config(c: &Value, img: Option<&Value>) -> Value {
    let mut cfg = c["Config"].clone();
    let id = s(&c["Id"]);
    let o = cfg.as_object_mut().unwrap();
    if o.get("Hostname").and_then(Value::as_str) == Some(&short(&id)) {
        o.remove("Hostname");
    }
    let Some(ic) = img.map(|i| &i["Config"]) else {
        return cfg;
    };
    if let Some(ienv) = ic["Env"].as_array() {
        if let Some(env) = o.get_mut("Env").and_then(Value::as_array_mut) {
            env.retain(|v| !ienv.contains(v));
        }
    }
    for k in [
        "Cmd",
        "Entrypoint",
        "WorkingDir",
        "User",
        "Healthcheck",
        "StopSignal",
        "Shell",
        "OnBuild",
    ] {
        if o.get(k).is_some_and(|v| *v == ic[k] || v.is_null()) {
            o.remove(k);
        }
    }
    for k in ["Labels", "ExposedPorts", "Volumes"] {
        if let (Some(m), Some(im)) = (
            o.get_mut(k).and_then(Value::as_object_mut),
            ic[k].as_object(),
        ) {
            m.retain(|key, v| {
                k != "Labels" && !im.contains_key(key) || k == "Labels" && im.get(key) != Some(v)
            });
        }
    }
    cfg
}

pub fn quote(a: &str) -> String {
    if !a.is_empty()
        && a.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c))
    {
        a.to_string()
    } else {
        format!("'{}'", a.replace('\'', r"'\''"))
    }
}

fn run_command(c: &Value, cfg: &Value) -> String {
    let h = &c["HostConfig"];
    let mut a: Vec<String> = vec![
        "docker run -d".into(),
        format!("--name {}", quote(&name_of(c))),
    ];
    let rp = s(&h["RestartPolicy"]["Name"]);
    if !rp.is_empty() && rp != "no" {
        let n = h["RestartPolicy"]["MaximumRetryCount"]
            .as_u64()
            .unwrap_or(0);
        a.push(if rp == "on-failure" && n > 0 {
            format!("--restart on-failure:{n}")
        } else {
            format!("--restart {rp}")
        });
    }
    let net = s(&h["NetworkMode"]);
    if !net.is_empty() && net != "default" && net != "bridge" {
        a.push(format!("--network {}", quote(&net)));
    }
    if let Some(hn) = cfg["Hostname"].as_str() {
        a.push(format!("--hostname {}", quote(hn)));
    }
    if h["Privileged"].as_bool() == Some(true) {
        a.push("--privileged".into());
    }
    for cap in strs(&h["CapAdd"]) {
        a.push(format!("--cap-add {cap}"));
    }
    if let Some(pb) = h["PortBindings"].as_object() {
        for (port, binds) in pb {
            for b in binds.as_array().into_iter().flatten() {
                let ip = s(&b["HostIp"]);
                let hp = s(&b["HostPort"]);
                let cp = port.trim_end_matches("/tcp");
                a.push(format!(
                    "-p {}{}:{cp}",
                    if ip.is_empty() || ip == "0.0.0.0" {
                        String::new()
                    } else {
                        format!("{ip}:")
                    },
                    hp
                ));
            }
        }
    }
    for b in strs(&h["Binds"]) {
        a.push(format!("-v {}", quote(&b)));
    }
    for m in h["Mounts"].as_array().into_iter().flatten() {
        a.push(format!(
            "--mount {}",
            quote(&format!(
                "type={},source={},target={}{}",
                s(&m["Type"]),
                s(&m["Source"]),
                s(&m["Target"]),
                if m["ReadOnly"].as_bool() == Some(true) {
                    ",readonly"
                } else {
                    ""
                }
            ))
        ));
    }
    for d in h["Devices"].as_array().into_iter().flatten() {
        a.push(format!(
            "--device {}:{}",
            quote(&s(&d["PathOnHost"])),
            quote(&s(&d["PathInContainer"]))
        ));
    }
    for env in strs(&cfg["Env"]) {
        a.push(format!("-e {}", quote(&env)));
    }
    if let Some(l) = cfg["Labels"].as_object() {
        for (k, v) in l.iter().filter(|(k, _)| {
            !k.starts_with("com.docker.compose") && !k.starts_with("org.opencontainers")
        }) {
            a.push(format!("--label {}", quote(&format!("{k}={}", s(v)))));
        }
    }
    if let Some(ep) = cfg["Entrypoint"].as_array() {
        a.push(format!(
            "--entrypoint {}",
            quote(&ep.iter().map(|x| s(x)).collect::<Vec<_>>().join(" "))
        ));
    }
    a.push(quote(&s(&c["Config"]["Image"])));
    for x in strs(&cfg["Cmd"]) {
        a.push(quote(&x));
    }
    a.join(" \\\n  ")
}

pub async fn detail(e: &Engine, st: &State, id: &str) -> Result<ContainerDetail> {
    let c = inspect(e, id).await?;
    let img = e.get(&image_path(&s(&c["Image"]))).await.ok();
    let cfg = user_config(&c, img.as_ref());
    let ov = overview(e, st).await;
    let container = ov
        .containers
        .into_iter()
        .find(|x| x.id == s(&c["Id"]))
        .unwrap_or_default();
    let mut labels: Vec<(String, String)> = c["Config"]["Labels"]
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), s(v))).collect())
        .unwrap_or_default();
    labels.sort();
    Ok(ContainerDetail {
        cmd: strs(&c["Config"]["Cmd"]),
        entrypoint: strs(&c["Config"]["Entrypoint"]),
        env: strs(&c["Config"]["Env"]),
        mounts: c["Mounts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| ContainerMount {
                kind: s(&m["Type"]),
                source: if s(&m["Type"]) == "volume" {
                    s(&m["Name"])
                } else {
                    s(&m["Source"])
                },
                destination: s(&m["Destination"]),
                rw: m["RW"].as_bool().unwrap_or(true),
            })
            .collect(),
        labels,
        ips: c["NetworkSettings"]["Networks"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), s(&v["IPAddress"])))
                    .collect()
            })
            .unwrap_or_default(),
        started_at: s(&c["State"]["StartedAt"]),
        restart_count: c["RestartCount"].as_u64().unwrap_or(0) as u32,
        run_command: run_command(&c, &cfg),
        container,
    })
}

/// Split Docker's log stream (8-byte frame headers unless the container has a TTY).
pub fn demux(b: &[u8], tty: bool) -> Vec<(bool, String)> {
    let mut chunks = vec![];
    if tty {
        chunks.push((false, String::from_utf8_lossy(b).into_owned()));
    } else {
        let mut i = 0;
        while i + 8 <= b.len() {
            let n = u32::from_be_bytes([b[i + 4], b[i + 5], b[i + 6], b[i + 7]]) as usize;
            let end = (i + 8 + n).min(b.len());
            chunks.push((
                b[i] == 2,
                String::from_utf8_lossy(&b[i + 8..end]).into_owned(),
            ));
            i = end;
        }
    }
    chunks
        .into_iter()
        .flat_map(|(err, t)| {
            t.lines()
                .filter(|l| !l.is_empty())
                .map(|l| (err, l.to_string()))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn to_line((err, l): (bool, String)) -> LogLine {
    let (ts, text) = match l.split_once(' ') {
        Some((ts, t)) if ts.len() >= 20 && ts.as_bytes()[4] == b'-' => {
            (ts.to_string(), t.to_string())
        }
        _ => (String::new(), l),
    };
    LogLine { ts, err, text }
}

pub async fn logs(e: &Engine, id: &str, tail: u32) -> Result<Vec<LogLine>> {
    let c = inspect(e, id).await?;
    let tty = c["Config"]["Tty"].as_bool().unwrap_or(false);
    let b = e
        .call(
            "GET",
            &format!(
                "/containers/{}/logs?stdout=1&stderr=1&timestamps=1&tail={}",
                s(&c["Id"]),
                tail.clamp(1, 5000)
            ),
            None,
        )
        .await?;
    Ok(demux(&b, tty).into_iter().map(to_line).collect())
}

pub async fn action(e: &Engine, id: &str, op: ContainerOp) -> Result<String> {
    let c = inspect(e, id).await?;
    let name = name_of(&c);
    let cid = s(&c["Id"]);
    let t = c["Config"]["StopTimeout"].as_u64().unwrap_or(10);
    let long = Duration::from_secs(t + 60);
    match op {
        ContainerOp::Start => {
            e.call("POST", &format!("/containers/{cid}/start"), None)
                .await?;
            Ok(format!("Started {name}"))
        }
        ContainerOp::Stop => {
            e.call_t("POST", &format!("/containers/{cid}/stop?t={t}"), None, long)
                .await?;
            Ok(format!("Stopped {name}"))
        }
        ContainerOp::Restart => {
            e.call_t(
                "POST",
                &format!("/containers/{cid}/restart?t={t}"),
                None,
                long,
            )
            .await?;
            Ok(format!("Restarted {name}"))
        }
        ContainerOp::Remove => {
            if c["State"]["Running"].as_bool() == Some(true) {
                e.call_t("POST", &format!("/containers/{cid}/stop?t={t}"), None, long)
                    .await?;
            }
            e.delete(&format!("/containers/{cid}?v=0")).await?;
            Ok(format!("Removed {name}; its volumes were kept"))
        }
    }
}

// ---------------- exec (terminal) ----------------

/// A shell running in a container: Docker's upgraded exec stream, or the mock shell.
pub enum Shell {
    Real { io: tokio::net::UnixStream, exec: String },
    Mock(crate::mock_docker::MockShell),
}

/// POST with `Upgrade: tcp`; on success Docker hands over the raw connection.
async fn upgrade(sock: &str, path: &str, body: &Value) -> Result<tokio::net::UnixStream> {
    let mut io = tokio::net::UnixStream::connect(sock).await.context("can't reach Docker")?;
    let b = serde_json::to_vec(body)?;
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: docker\r\nUser-Agent: server-manager\r\nConnection: Upgrade\r\nUpgrade: tcp\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        b.len()
    );
    io.write_all(head.as_bytes()).await?;
    io.write_all(&b).await?;
    // Read the response head byte by byte so no stream bytes are swallowed.
    let mut h = vec![];
    let mut byte = [0u8; 1];
    while !h.ends_with(b"\r\n\r\n") {
        if h.len() > 16384 {
            bail!("bad response from Docker");
        }
        let n = tokio::time::timeout(Duration::from_secs(15), io.read(&mut byte)).await.context("Docker didn't answer in time")??;
        if n == 0 {
            bail!("Docker closed the connection");
        }
        h.push(byte[0]);
    }
    let status: u16 = String::from_utf8_lossy(&h).split_whitespace().nth(1).and_then(|x| x.parse().ok()).unwrap_or(0);
    if status != 101 && status != 200 {
        let mut rest = vec![];
        let _ = tokio::time::timeout(Duration::from_secs(5), io.read_to_end(&mut rest)).await;
        let msg = serde_json::from_slice::<Value>(&rest).ok().and_then(|v| v["message"].as_str().map(str::to_string));
        bail!("{}", msg.unwrap_or_else(|| format!("Docker returned HTTP {status}")));
    }
    Ok(io)
}

pub async fn exec_open(e: &Engine, id: &str, cols: u16, rows: u16) -> Result<Shell> {
    let c = inspect(e, id).await?;
    if c["State"]["Running"].as_bool() != Some(true) {
        bail!("{} isn't running", name_of(&c));
    }
    let cid = s(&c["Id"]);
    match e {
        Engine::Mock(f) => {
            if !f.lock().unwrap().has_shell(&cid) {
                bail!("OCI runtime exec failed: unable to start container process: exec: \"/bin/sh\": stat /bin/sh: no such file or directory (the image has no shell)");
            }
            Ok(Shell::Mock(crate::mock_docker::MockShell::new(&name_of(&c), &short(&cid))))
        }
        Engine::Real(sock) => {
            let ex = e
                .post(
                    &format!("/containers/{cid}/exec"),
                    Some(&json!({
                        "AttachStdin": true, "AttachStdout": true, "AttachStderr": true, "Tty": true,
                        "Env": ["TERM=xterm-256color"],
                        "ConsoleSize": [rows, cols],
                        "Cmd": ["/bin/sh", "-c", "if [ -x /bin/bash ]; then exec /bin/bash; else exec /bin/sh; fi"],
                    })),
                )
                .await?;
            let exec = s(&ex["Id"]);
            let io = upgrade(sock, &format!("/exec/{exec}/start"), &json!({"Detach": false, "Tty": true, "ConsoleSize": [rows, cols]})).await?;
            Ok(Shell::Real { io, exec })
        }
    }
}

pub async fn exec_resize(e: &Engine, exec: &str, cols: u16, rows: u16) {
    let _ = e.call("POST", &format!("/exec/{exec}/resize?h={rows}&w={cols}"), None).await;
}

pub async fn exec_exit(e: &Engine, exec: &str) -> Option<i64> {
    e.get(&format!("/exec/{exec}/json")).await.ok()?["ExitCode"].as_i64()
}

// ---------------- pulling and updates ----------------

/// Pull an image; Ok(true) when the tag now points at a different image.
pub async fn pull(e: &Engine, image: &str) -> Result<bool> {
    if image.contains("@sha256:") {
        return Ok(false);
    }
    let before = e.get(&image_path(image)).await.ok().map(|i| s(&i["Id"]));
    let (repo, tag) = split_ref(image);
    let b = e
        .call_t(
            "POST",
            &format!("/images/create?fromImage={repo}&tag={tag}"),
            None,
            Duration::from_secs(1800),
        )
        .await?;
    // Progress is a stream of JSON objects; a failure shows up as an "error" field.
    for l in String::from_utf8_lossy(&b).lines() {
        if let Ok(v) = serde_json::from_str::<Value>(l) {
            if let Some(err) = v["error"].as_str() {
                bail!("pulling {image}: {err}");
            }
        }
    }
    let after = e.get(&image_path(image)).await.ok().map(|i| s(&i["Id"]));
    Ok(after.is_some() && after != before)
}

pub async fn check_updates(e: &Engine) -> Result<String> {
    let (_, all) = inspect_all(e).await?;
    let mut images: Vec<String> = all
        .iter()
        .map(|c| s(&c["Config"]["Image"]))
        .filter(|i| !i.contains("@sha256:"))
        .collect();
    images.sort();
    images.dedup();
    let mut failed = vec![];
    for i in &images {
        if let Err(err) = pull(e, i).await {
            failed.push(format!("{err:#}"));
        }
    }
    let (_, all) = inspect_all(e).await?;
    let mut ready = 0;
    for c in &all {
        if let Ok(i) = e.get(&image_path(&s(&c["Config"]["Image"]))).await {
            if s(&i["Id"]) != s(&c["Image"]) && !s(&c["Config"]["Image"]).contains("@sha256:") {
                ready += 1;
            }
        }
    }
    let mut msg = format!(
        "Checked {} image{}: {}",
        images.len(),
        if images.len() == 1 { "" } else { "s" },
        match ready {
            0 => "everything is up to date".to_string(),
            1 => "1 container has an update ready".to_string(),
            n => format!("{n} containers have updates ready"),
        }
    );
    if !failed.is_empty() {
        msg.push_str(&format!(". Failed: {}", failed.join("; ")));
    }
    Ok(msg)
}

/// The body for POST /containers/create that recreates `c` with the same settings.
pub fn create_body(c: &Value, old_img: Option<&Value>) -> Value {
    let mut body = user_config(c, old_img);
    let id = s(&c["Id"]);
    let name = name_of(c);
    let mut host = c["HostConfig"].clone();
    // Anonymous volumes (from the image's VOLUME) would otherwise be replaced by
    // empty new ones: carry them over explicitly.
    let mut mounts: Vec<Value> = host["Mounts"].as_array().cloned().unwrap_or_default();
    let taken: Vec<String> = mounts
        .iter()
        .map(|m| s(&m["Target"]))
        .chain(
            strs(&host["Binds"])
                .iter()
                .filter_map(|b| b.split(':').nth(1).map(str::to_string)),
        )
        .collect();
    for m in c["Mounts"].as_array().into_iter().flatten() {
        if s(&m["Type"]) == "volume"
            && is_anon(&s(&m["Name"]))
            && !taken.contains(&s(&m["Destination"]))
        {
            mounts.push(json!({"Type": "volume", "Source": s(&m["Name"]), "Target": s(&m["Destination"]), "ReadOnly": !m["RW"].as_bool().unwrap_or(true)}));
        }
    }
    if !mounts.is_empty() {
        host["Mounts"] = Value::Array(mounts);
    }
    let mode = s(&host["NetworkMode"]);
    let mut endpoints = Map::new();
    if !(mode == "host" || mode == "none" || mode.starts_with("container:")) {
        for (net, ep) in c["NetworkSettings"]["Networks"]
            .as_object()
            .into_iter()
            .flatten()
        {
            let aliases: Vec<Value> = strs(&ep["Aliases"])
                .into_iter()
                .filter(|a| *a != short(&id) && *a != name)
                .map(Value::String)
                .collect();
            let mut e = Map::new();
            for k in ["IPAMConfig", "Links", "DriverOpts"] {
                if !ep[k].is_null() {
                    e.insert(k.into(), ep[k].clone());
                }
            }
            if !aliases.is_empty() {
                e.insert("Aliases".into(), Value::Array(aliases));
            }
            endpoints.insert(net.clone(), Value::Object(e));
        }
    }
    let o = body.as_object_mut().unwrap();
    o.insert("HostConfig".into(), host);
    o.insert(
        "NetworkingConfig".into(),
        json!({ "EndpointsConfig": endpoints }),
    );
    body
}

/// Recreate a container from its image tag with identical settings; `change`
/// can adjust the config first. The old container is kept (renamed) until the
/// new one is up, and put back if anything fails.
pub async fn recreate(
    e: &Engine,
    id: &str,
    do_pull: bool,
    change: impl FnOnce(&mut Value),
) -> Result<String> {
    let c = inspect(e, id).await?;
    if label(&c, "com.docker.compose.project").is_some() {
        bail!("{} belongs to a Compose project: update it with docker compose instead", name_of(&c));
    }
    recreate_any(e, id, do_pull, change).await
}

/// Recreate even a Compose container. Its compose labels are kept, so Compose
/// still owns it, the same way Watchtower recreates such containers.
async fn recreate_any(
    e: &Engine,
    id: &str,
    do_pull: bool,
    change: impl FnOnce(&mut Value),
) -> Result<String> {
    let c = inspect(e, id).await?;
    let name = name_of(&c);
    let old = s(&c["Id"]);
    let image = s(&c["Config"]["Image"]);
    if do_pull {
        pull(e, &image).await?;
    }
    let old_img = e.get(&image_path(&s(&c["Image"]))).await.ok();
    let mut body = create_body(&c, old_img.as_ref());
    change(&mut body);
    let running = c["State"]["Running"].as_bool().unwrap_or(false);
    let t = c["Config"]["StopTimeout"].as_u64().unwrap_or(10);
    let tmp = format!("{name}{OLD_SUFFIX}");

    if running {
        e.call_t(
            "POST",
            &format!("/containers/{old}/stop?t={t}"),
            None,
            Duration::from_secs(t + 60),
        )
        .await?;
    }
    e.call(
        "POST",
        &format!("/containers/{old}/rename?name={tmp}"),
        None,
    )
    .await?;

    let restore = |why: String| {
        let (old, name) = (old.clone(), name.clone());
        async move {
            let _ = e
                .call(
                    "POST",
                    &format!("/containers/{old}/rename?name={name}"),
                    None,
                )
                .await;
            if running {
                let _ = e
                    .call("POST", &format!("/containers/{old}/start"), None)
                    .await;
            }
            anyhow::anyhow!("{why}. The old container was put back")
        }
    };
    let new = match e
        .post(&format!("/containers/create?name={name}"), Some(&body))
        .await
    {
        Ok(v) => s(&v["Id"]),
        Err(err) => {
            return Err(restore(format!("creating the new container failed: {err:#}")).await);
        }
    };
    if running {
        let started = match e
            .call("POST", &format!("/containers/{new}/start"), None)
            .await
        {
            Ok(_) => {
                // Catch containers that exit or crash-loop straight away.
                if !e.is_mock() {
                    tokio::time::sleep(Duration::from_secs(4)).await;
                }
                let n = inspect(e, &new).await?;
                if n["State"]["Running"].as_bool() == Some(true)
                    && n["State"]["Restarting"].as_bool() != Some(true)
                {
                    Ok(())
                } else {
                    let tail = logs(e, &new, 8)
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .map(|l| l.text)
                        .collect::<Vec<_>>()
                        .join("\n");
                    Err(format!(
                        "the new container stopped right away ({})\n{tail}",
                        s(&n["State"]["Status"])
                    ))
                }
            }
            Err(err) => Err(format!("starting the new container failed: {err:#}")),
        };
        if let Err(why) = started {
            let _ = e.delete(&format!("/containers/{new}?force=1&v=0")).await;
            return Err(restore(why).await);
        }
    }
    e.delete(&format!("/containers/{old}?force=1&v=0"))
        .await
        .context("removing the old container")?;
    let new_img = inspect(e, &new)
        .await
        .map(|n| s(&n["Image"]))
        .unwrap_or_default();
    Ok(if new_img != s(&c["Image"]) {
        format!("Recreated {name} on the new image ({})", short(&new_img))
    } else {
        format!("Recreated {name}")
    })
}

// ---------------- images and volumes ----------------

pub async fn images(e: &Engine) -> Result<Vec<DockerImage>> {
    let list = e.get("/images/json").await?;
    let cs = e.get("/containers/json?all=1").await?;
    let mut out: Vec<DockerImage> = list
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| {
            let id = s(&i["Id"]);
            let tags: Vec<String> = strs(&i["RepoTags"])
                .into_iter()
                .filter(|t| t != "<none>:<none>")
                .collect();
            let used_by = cs
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| s(&c["ImageID"]) == id)
                .map(|c| {
                    strs(&c["Names"])
                        .first()
                        .cloned()
                        .unwrap_or_default()
                        .trim_start_matches('/')
                        .to_string()
                })
                .collect();
            DockerImage {
                dangling: tags.is_empty(),
                tags,
                size: i["Size"].as_u64().unwrap_or(0),
                created: i["Created"].as_i64().unwrap_or(0),
                used_by,
                id,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        (a.used_by.is_empty(), a.dangling, a.tags.first().cloned()).cmp(&(
            b.used_by.is_empty(),
            b.dangling,
            b.tags.first().cloned(),
        ))
    });
    Ok(out)
}

pub async fn remove_image(e: &Engine, id: &str) -> Result<String> {
    e.call_t("DELETE", &format!("/images/{id}"), None, Duration::from_secs(600)).await?;
    Ok(format!("Removed image {}", short(id)))
}

fn freed(v: &Value) -> String {
    let b = v["SpaceReclaimed"].as_u64().unwrap_or(0) as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else {
        format!("{:.0} MB", b / 1e6)
    }
}

pub async fn prune_images(e: &Engine, all: bool) -> Result<String> {
    let q = if all {
        "?filters=%7B%22dangling%22%3A%5B%22false%22%5D%7D"
    } else {
        ""
    };
    let v = e.post_long(&format!("/images/prune{q}")).await?;
    let n = v["ImagesDeleted"]
        .as_array()
        .map(|a| a.iter().filter(|x| !x["Deleted"].is_null()).count())
        .unwrap_or(0);
    Ok(format!(
        "Removed {n} image{}, freed {}",
        if n == 1 { "" } else { "s" },
        freed(&v)
    ))
}

pub async fn volumes(e: &Engine) -> Result<Vec<DockerVolume>> {
    let df = e
        .call_t(
            "GET",
            "/system/df?type=volume",
            None,
            Duration::from_secs(300),
        )
        .await?;
    let df: Value = serde_json::from_slice(&df)?;
    let (_, all) = inspect_all(e).await?;
    let mut out: Vec<DockerVolume> = df["Volumes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| {
            let name = s(&v["Name"]);
            let used_by = all
                .iter()
                .filter(|c| {
                    c["Mounts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|m| s(&m["Name"]) == name)
                })
                .map(name_of)
                .collect();
            DockerVolume {
                anonymous: is_anon(&name),
                driver: s(&v["Driver"]),
                mountpoint: s(&v["Mountpoint"]),
                size: v["UsageData"]["Size"]
                    .as_i64()
                    .filter(|n| *n >= 0)
                    .map(|n| n as u64),
                used_by,
                created: s(&v["CreatedAt"]),
                name,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        (a.used_by.is_empty(), a.anonymous, a.name.clone()).cmp(&(
            b.used_by.is_empty(),
            b.anonymous,
            b.name.clone(),
        ))
    });
    Ok(out)
}

pub async fn remove_volume(e: &Engine, name: &str) -> Result<String> {
    e.delete(&format!("/volumes/{name}")).await?;
    Ok(format!(
        "Removed volume {}",
        if is_anon(name) {
            short(name)
        } else {
            name.to_string()
        }
    ))
}

pub async fn prune_volumes(e: &Engine) -> Result<String> {
    let v = e.post_long("/volumes/prune").await?;
    let n = v["VolumesDeleted"].as_array().map(Vec::len).unwrap_or(0);
    Ok(format!(
        "Removed {n} unused anonymous volume{}, freed {}",
        if n == 1 { "" } else { "s" },
        freed(&v)
    ))
}

// ---------------- Watchtower ----------------

fn is_watchtower(c: &Value) -> bool {
    s(&c["Config"]["Image"])
        .to_lowercase()
        .contains("watchtower")
        && !name_of(c).ends_with(OLD_SUFFIX)
}

const VALUE_FLAGS: &[&str] = &[
    "-s",
    "--schedule",
    "-i",
    "--interval",
    "-n",
    "--notifications",
    "--notification-url",
    "-H",
    "--host",
    "-t",
    "--stop-timeout",
    "--scope",
    "--http-api-token",
    "-a",
    "--api-version",
    "--log-level",
    "--notification-template",
    "--notification-title-tag",
    "--notifications-level",
    "--notification-email-from",
    "--notification-email-to",
    "--notification-email-server",
    "--notification-email-server-port",
    "--notification-email-server-user",
    "--notification-email-server-password",
    "--notification-email-delay",
    "--notification-email-subjecttag",
    "--notification-slack-hook-url",
    "--notification-slack-identifier",
    "--notification-slack-channel",
    "--notification-slack-icon-emoji",
    "--notification-slack-icon-url",
    "--notification-msteams-hook",
    "--notification-gotify-url",
    "--notification-gotify-token",
    "--notifications-delay",
    "--warn-on-head-failure",
    "--log-format",
    "--http-api-port",
    "--health-check-interval",
];

/// The settings, the containers named as arguments, and whether notifications are set.
pub fn parse_watchtower(env: &[String], cmd: &[String]) -> (WatchtowerSettings, Vec<String>, bool) {
    let mut st = WatchtowerSettings {
        interval_secs: 86400,
        ..Default::default()
    };
    let mut only = vec![];
    let mut notify = false;
    let truthy = |v: &str| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on");
    for kv in env {
        let Some((k, v)) = kv.split_once('=') else {
            continue;
        };
        match k {
            "WATCHTOWER_SCHEDULE" if !v.is_empty() => st.schedule = Some(v.to_string()),
            "WATCHTOWER_POLL_INTERVAL" => st.interval_secs = v.parse().unwrap_or(st.interval_secs),
            "WATCHTOWER_CLEANUP" => st.cleanup = truthy(v),
            "WATCHTOWER_MONITOR_ONLY" => st.monitor_only = truthy(v),
            "WATCHTOWER_LABEL_ENABLE" => st.label_enable = truthy(v),
            "WATCHTOWER_INCLUDE_STOPPED" => st.include_stopped = truthy(v),
            "WATCHTOWER_NOTIFICATIONS" | "WATCHTOWER_NOTIFICATION_URL" if !v.is_empty() => {
                notify = true
            }
            _ => {}
        }
    }
    let mut it = cmd.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if a.starts_with('-') => (f, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        if !flag.starts_with('-') {
            only.push(a.trim_start_matches('/').to_string());
            continue;
        }
        let takes = VALUE_FLAGS.contains(&flag);
        let val = if takes {
            inline.clone().or_else(|| it.next().cloned())
        } else {
            inline.clone()
        };
        let on = val.as_deref().map(truthy).unwrap_or(true);
        match flag {
            "-s" | "--schedule" => st.schedule = val,
            "-i" | "--interval" => {
                st.interval_secs = val.and_then(|v| v.parse().ok()).unwrap_or(st.interval_secs)
            }
            "-c" | "--cleanup" => st.cleanup = on,
            "-m" | "--monitor-only" => st.monitor_only = on,
            "--label-enable" => st.label_enable = on,
            "-S" | "--include-stopped" => st.include_stopped = on,
            "-n" | "--notifications" | "--notification-url" => notify = true,
            _ => {}
        }
    }
    (st, only, notify)
}

/// Is this container updated by Watchtower?
fn watched(w: &Watchtower, c: &Value) -> bool {
    let l = label(c, WT_LABEL);
    if l == Some("false") {
        return false;
    }
    if !w.only.is_empty() {
        return w.only.contains(&name_of(c));
    }
    !w.settings.label_enable || l == Some("true")
}

/// Watchtower's logfmt lines: key=value with quoted values.
fn logfmt(line: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else { break };
        let key = rest[..eq].trim().to_string();
        rest = &rest[eq + 1..];
        let val;
        if let Some(r) = rest.strip_prefix('"') {
            let mut end = 0;
            let b = r.as_bytes();
            while end < b.len() && !(b[end] == b'"' && (end == 0 || b[end - 1] != b'\\')) {
                end += 1;
            }
            val = r[..end].replace("\\\"", "\"");
            rest = r.get(end + 1..).unwrap_or("").trim_start();
        } else {
            let end = rest.find(' ').unwrap_or(rest.len());
            val = rest[..end].to_string();
            rest = rest[end..].trim_start();
        }
        out.insert(key, val);
    }
    out
}

/// Runs and updates from Watchtower's log. Understands containrrr/watchtower
/// ("Session done" Scanned=…, "Found new <image> image", "Creating /name") and
/// the nickfedor/watchtower fork ("Update session completed" scanned=…,
/// "Found new image" image=…, "Started new container" container=…).
pub fn parse_history(lines: &[LogLine]) -> (Vec<WatchtowerRun>, Vec<WatchtowerUpdate>) {
    let mut runs = vec![];
    let mut updates = vec![];
    let mut found: Option<String> = None;
    for l in lines {
        let f = logfmt(&l.text);
        let time = f.get("time").cloned().unwrap_or_else(|| l.ts.clone());
        let msg = f.get("msg").or_else(|| f.get("message")).map(String::as_str).unwrap_or("");
        let field = |k: &str| f.get(k).or_else(|| f.get(&k.to_lowercase()));
        if msg == "Session done" || msg == "Update session completed" {
            let n = |k: &str| field(k).and_then(|v| v.parse().ok()).unwrap_or(0);
            runs.push(WatchtowerRun {
                time,
                scanned: n("Scanned"),
                updated: n("Updated"),
                failed: n("Failed"),
            });
        } else if msg == "Found new image" {
            found = f.get("image").cloned();
        } else if let Some(r) = msg.strip_prefix("Found new ") {
            found = r.rsplit_once(" image").map(|(i, _)| i.to_string());
        } else if msg == "Started new container" {
            let name = f.get("container").map(|c| c.trim_start_matches('/').to_string()).unwrap_or_default();
            let image = f.get("image").cloned().or_else(|| found.take()).unwrap_or_default();
            updates.push(WatchtowerUpdate { time, container: name, image });
        } else if let Some(n) = msg.strip_prefix("Creating /") {
            updates.push(WatchtowerUpdate {
                time,
                container: n.to_string(),
                image: found.take().unwrap_or_default(),
            });
        }
    }
    // Newest first, by Watchtower's own timestamp ("Run now" output has no Docker one).
    runs.sort_by(|a, b| b.time.cmp(&a.time));
    updates.sort_by(|a, b| b.time.cmp(&a.time));
    runs.truncate(12);
    updates.truncate(20);
    (runs, updates)
}

/// Keep the last lines of "Run now" output on disk.
fn save_run_output(st: &State, out: &[u8]) {
    let Some(path) = st.run_log.get() else { return };
    let new: Vec<String> = demux(out, false).into_iter().map(|(_, l)| l).filter(|l| !l.trim().is_empty()).collect();
    let mut all: Vec<String> = std::fs::read_to_string(path).unwrap_or_default().lines().map(String::from).collect();
    all.extend(new);
    let keep = all.len().saturating_sub(2000);
    let _ = std::fs::write(path, all[keep..].join("\n") + "\n");
}

fn saved_run_output(st: &State) -> Vec<LogLine> {
    st.run_log
        .get()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| t.lines().map(|l| to_line((false, l.to_string()))).collect())
        .unwrap_or_default()
}

async fn watchtower(e: &Engine, c: &Value, st: &State) -> Watchtower {
    let (settings, only, notifications) =
        parse_watchtower(&strs(&c["Config"]["Env"]), &strs(&c["Config"]["Cmd"]));
    let mut lines = logs(e, &s(&c["Id"]), 3000).await.unwrap_or_default();
    let run_now = st.run_now.lock().unwrap().clone();
    if st.run_log.get().is_some() {
        lines.extend(saved_run_output(st));
    } else if let Some(Some(out)) = &run_now {
        lines.extend(demux(out, false).into_iter().map(to_line));
    }
    let (runs, updates) = parse_history(&lines);
    Watchtower {
        container: name_of(c),
        running: c["State"]["Running"].as_bool().unwrap_or(false),
        image: s(&c["Config"]["Image"]),
        settings,
        only,
        notifications,
        runs,
        updates,
        run_now_active: matches!(run_now, Some(None)),
    }
}

async fn find_watchtower(e: &Engine) -> Result<Value> {
    let (_, all) = inspect_all(e).await?;
    all.into_iter()
        .find(is_watchtower)
        .context("no Watchtower container found")
}

/// Watchtower's own arguments without the scheduling flags (for --run-once).
fn without_flags(cmd: &[String], drop: &[&str]) -> Vec<String> {
    let mut out = vec![];
    let mut it = cmd.iter();
    while let Some(a) = it.next() {
        let flag = a.split_once('=').map(|(f, _)| f).unwrap_or(a);
        if drop.contains(&flag) {
            if VALUE_FLAGS.contains(&flag) && !a.contains('=') {
                it.next();
            }
            continue;
        }
        out.push(a.clone());
    }
    out
}

/// Run one Watchtower pass inside the existing Watchtower container. (A second
/// Watchtower container would stop the first one: it removes "excess instances".)
pub async fn run_now(e: &'static Engine, st: &'static State) -> Result<String> {
    let c = find_watchtower(e).await?;
    if c["State"]["Running"].as_bool() != Some(true) {
        bail!("{} isn't running", name_of(&c));
    }
    {
        let mut r = st.run_now.lock().unwrap();
        if matches!(*r, Some(None)) {
            bail!("a run is already in progress");
        }
        *r = Some(None);
    }
    let mut cmd = strs(&c["Config"]["Entrypoint"]);
    if cmd.is_empty() {
        cmd.push("/watchtower".into());
    }
    cmd.extend(without_flags(
        &strs(&c["Config"]["Cmd"]),
        &["-s", "--schedule", "-i", "--interval", "-R", "--run-once"],
    ));
    cmd.push("--run-once".into());
    let id = s(&c["Id"]);
    tokio::spawn(async move {
        let out = async {
            // The exec'd process inherits the container's env, so drop the schedule there too.
            let exec = e
                .post(&format!("/containers/{id}/exec"), Some(&json!({"AttachStdout": true, "AttachStderr": true, "Cmd": cmd, "Env": ["WATCHTOWER_SCHEDULE=", "WATCHTOWER_RUN_ONCE=true"]})))
                .await?;
            e.call_t("POST", &format!("/exec/{}/start", s(&exec["Id"])), Some(&json!({"Detach": false, "Tty": false})), Duration::from_secs(3600)).await
        }
        .await;
        let bytes = out.unwrap_or_else(|err| {
            let msg = format!(
                "time=\"{}\" level=error msg=\"Run now failed: {err:#}\"\n",
                chrono_now()
            );
            let mut b = vec![1, 0, 0, 0];
            b.extend((msg.len() as u32).to_be_bytes());
            b.extend(msg.as_bytes());
            b
        });
        save_run_output(st, &bytes);
        *st.run_now.lock().unwrap() = Some(Some(bytes));
    });
    Ok("Watchtower is checking for updates now".into())
}

fn chrono_now() -> String {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("@{}", d.as_secs())
}

fn check_settings(new: &WatchtowerSettings) -> Result<()> {
    if let Some(sch) = &new.schedule {
        if !proto::validate::cron6(sch) {
            bail!(
                "schedule: 6 cron fields (seconds minutes hours day month weekday), e.g. 0 0 4 * * *"
            );
        }
    } else if !(300..=30 * 86400).contains(&new.interval_secs) {
        bail!("interval: between 5 minutes and 30 days");
    }
    Ok(())
}

/// `env` with the WATCHTOWER_* settings replaced (other variables kept, in order).
pub fn settings_env(env: &[String], new: &WatchtowerSettings) -> Vec<String> {
    let want: Vec<(&str, Option<String>)> = vec![
        ("WATCHTOWER_SCHEDULE", new.schedule.clone()),
        (
            "WATCHTOWER_POLL_INTERVAL",
            new.schedule
                .is_none()
                .then(|| new.interval_secs.to_string()),
        ),
        ("WATCHTOWER_CLEANUP", new.cleanup.then(|| "true".into())),
        (
            "WATCHTOWER_MONITOR_ONLY",
            new.monitor_only.then(|| "true".into()),
        ),
        (
            "WATCHTOWER_LABEL_ENABLE",
            new.label_enable.then(|| "true".into()),
        ),
        (
            "WATCHTOWER_INCLUDE_STOPPED",
            new.include_stopped.then(|| "true".into()),
        ),
    ];
    let mut out: Vec<String> = env
        .iter()
        .filter(|kv| !want.iter().any(|(k, _)| kv.split('=').next() == Some(k)))
        .cloned()
        .collect();
    out.extend(
        want.into_iter()
            .filter_map(|(k, v)| v.map(|v| format!("{k}={v}"))),
    );
    out
}

/// Create and start a Watchtower container.
pub async fn setup_watchtower(e: &Engine, image: &str, new: &WatchtowerSettings) -> Result<String> {
    check_settings(new)?;
    if !proto::validate::image_ref(image) {
        bail!("invalid image name");
    }
    if let Ok(w) = find_watchtower(e).await {
        bail!("Watchtower already runs as {}", name_of(&w));
    }
    pull(e, image).await?;
    let ver = e.get("/version").await?;
    let tz = if e.is_mock() {
        "Europe/Sofia".to_string()
    } else {
        std::fs::read_to_string("/etc/timezone")
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let mut env = settings_env(&[], new);
    if !tz.is_empty() {
        // The schedule is read in this timezone (Watchtower defaults to UTC).
        env.push(format!("TZ={tz}"));
    }
    // Older Watchtower builds default to an API version newer Docker refuses.
    env.push(format!("DOCKER_API_VERSION={}", s(&ver["ApiVersion"])));
    let body = json!({
        "Image": image,
        "Env": env,
        "HostConfig": {"Binds": ["/var/run/docker.sock:/var/run/docker.sock"], "RestartPolicy": {"Name": "unless-stopped"}},
    });
    let c = e
        .post("/containers/create?name=watchtower", Some(&body))
        .await?;
    e.call("POST", &format!("/containers/{}/start", s(&c["Id"])), None)
        .await?;
    Ok("Watchtower is running".into())
}

/// Install Docker (Ubuntu's docker.io + compose plugin) in the background, or start it.
pub async fn setup_docker(e: &'static Engine, st: &'static State) -> Result<String> {
    if installed(e) {
        if let Engine::Mock(f) = e {
            f.lock().unwrap().running = true;
        } else {
            let out = tokio::process::Command::new("/usr/bin/systemctl")
                .args(["enable", "--now", "docker.socket", "docker.service"])
                .output()
                .await?;
            if !out.status.success() {
                bail!(
                    "starting Docker failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
        }
        return Ok("Docker started".into());
    }
    {
        let mut i = st.install.lock().unwrap();
        if i.as_ref().is_some_and(|i| i.running) {
            bail!("the install is already running");
        }
        *i = Some(InstallStatus {
            running: true,
            ok: None,
            log: vec!["Installing Docker…".into()],
        });
    }
    let push = move |line: String| {
        if let Some(i) = st.install.lock().unwrap().as_mut() {
            i.log.push(line);
            let n = i.log.len();
            if n > 200 {
                i.log.drain(..n - 200);
            }
        }
    };
    tokio::spawn(async move {
        let r: Result<()> = async {
            if let Engine::Mock(f) = e {
                for l in ["Reading package lists...", "The following NEW packages will be installed:", "  containerd docker-compose-v2 docker.io runc", "Setting up docker.io ...", "Created symlink /etc/systemd/system/sockets.target.wants/docker.socket"] {
                    tokio::time::sleep(Duration::from_millis(700)).await;
                    push(l.into());
                }
                let mut f = f.lock().unwrap();
                f.installed = true;
                f.running = true;
                return Ok(());
            }
            let steps: [(&str, &[&str]); 3] = [
                ("/usr/bin/apt-get", &["update"]),
                ("/usr/bin/apt-get", &["install", "-y", "--no-install-recommends", "docker.io", "docker-compose-v2"]),
                ("/usr/bin/systemctl", &["enable", "--now", "docker.socket", "docker.service"]),
            ];
            for (prog, args) in steps {
                push(format!("$ {} {}", prog.rsplit('/').next().unwrap_or(prog), args.join(" ")));
                let mut child = tokio::process::Command::new(prog)
                    .args(args)
                    .env("DEBIAN_FRONTEND", "noninteractive")
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()?;
                let mut out = tokio::io::BufReader::new(child.stdout.take().unwrap());
                let mut err = tokio::io::BufReader::new(child.stderr.take().unwrap());
                let (mut a, mut b) = (String::new(), String::new());
                loop {
                    use tokio::io::AsyncBufReadExt;
                    tokio::select! {
                        n = out.read_line(&mut a) => { if n? == 0 { break } push(a.trim_end().to_string()); a.clear(); }
                        n = err.read_line(&mut b) => { if n? > 0 { push(b.trim_end().to_string()); b.clear(); } }
                    }
                }
                let mut rest = String::new();
                tokio::io::AsyncReadExt::read_to_string(&mut err, &mut rest).await?;
                rest.lines().for_each(|l| push(l.to_string()));
                let status = child.wait().await?;
                if !status.success() {
                    bail!("{} failed ({status})", prog.rsplit('/').next().unwrap_or(prog));
                }
            }
            Ok(())
        }
        .await;
        let mut i = st.install.lock().unwrap();
        if let Some(i) = i.as_mut() {
            i.running = false;
            i.ok = Some(r.is_ok());
            i.log.push(match &r {
                Ok(()) => "Docker is installed and running.".into(),
                Err(err) => format!("Install failed: {err:#}"),
            });
        }
    });
    Ok("Installing Docker; this takes a minute or two".into())
}

/// Apply settings as WATCHTOWER_* env vars (dropping the equivalent flags) and recreate.
pub async fn configure_watchtower(e: &Engine, new: &WatchtowerSettings) -> Result<String> {
    check_settings(new)?;
    let c = find_watchtower(e).await?;
    let new = new.clone();
    let msg = recreate(e, &s(&c["Id"]), false, move |body| {
        body["Env"] = json!(settings_env(&strs(&body["Env"]), &new));
        let cmd = without_flags(
            &strs(&body["Cmd"]),
            &[
                "-s",
                "--schedule",
                "-i",
                "--interval",
                "-c",
                "--cleanup",
                "-m",
                "--monitor-only",
                "--label-enable",
                "-S",
                "--include-stopped",
            ],
        );
        body["Cmd"] = json!(cmd);
    })
    .await?;
    Ok(format!("Watchtower settings saved. {msg}"))
}

/// Opt a container in or out of Watchtower (a label, so it needs a recreate).
pub async fn set_auto_update(e: &Engine, id: &str, on: bool) -> Result<String> {
    let c = inspect(e, id).await?;
    let label_mode = find_watchtower(e)
        .await
        .map(|w| {
            parse_watchtower(&strs(&w["Config"]["Env"]), &strs(&w["Config"]["Cmd"]))
                .0
                .label_enable
        })
        .unwrap_or(false);
    let msg = recreate_any(e, &s(&c["Id"]), false, move |body| {
        let labels = body
            .as_object_mut()
            .unwrap()
            .entry("Labels")
            .or_insert_with(|| json!({}));
        if !labels.is_object() {
            *labels = json!({});
        }
        let l = labels.as_object_mut().unwrap();
        match (on, label_mode) {
            (true, false) => {
                l.remove(WT_LABEL);
            }
            (true, true) => {
                l.insert(WT_LABEL.into(), "true".into());
            }
            (false, _) => {
                l.insert(WT_LABEL.into(), "false".into());
            }
        }
    })
    .await?;
    Ok(format!(
        "{msg}: Watchtower {} it",
        if on {
            "now updates"
        } else {
            "no longer updates"
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_and_refs() {
        let r = parse_http(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"a\":\r\n2\r\n1}\r\n0\r\n\r\n").unwrap();
        assert_eq!(
            (r.status, r.body.as_slice()),
            (200, b"{\"a\":1}".as_slice())
        );
        assert_eq!(
            parse_http(b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\n\r\n{}")
                .unwrap()
                .status,
            404
        );
        assert_eq!(
            split_ref("lscr.io/linuxserver/plex:latest"),
            ("lscr.io/linuxserver/plex".into(), "latest".into())
        );
        assert_eq!(
            split_ref("registry:5000/app"),
            ("registry:5000/app".into(), "latest".into())
        );
        assert_eq!(
            split_ref("nginx:1.27-alpine"),
            ("nginx".into(), "1.27-alpine".into())
        );
    }

    #[test]
    fn demuxes_logs() {
        let mut b = vec![1, 0, 0, 0, 0, 0, 0, 34];
        b.extend(b"2026-11-29T10:00:00.000000000Z hi\n");
        b.extend([2, 0, 0, 0, 0, 0, 0, 5]);
        b.extend(b"oops\n");
        let l: Vec<LogLine> = demux(&b, false).into_iter().map(to_line).collect();
        assert_eq!(
            (l[0].ts.as_str(), l[0].text.as_str(), l[0].err),
            ("2026-11-29T10:00:00.000000000Z", "hi", false)
        );
        assert_eq!(
            (l[1].ts.as_str(), l[1].text.as_str(), l[1].err),
            ("", "oops", true)
        );
    }

    #[test]
    fn watchtower_settings_and_history() {
        let (st, only, n) = parse_watchtower(
            &[
                "WATCHTOWER_CLEANUP=true".into(),
                "WATCHTOWER_NOTIFICATION_URL=ntfy://x".into(),
            ],
            &[
                "--schedule".into(),
                "0 0 4 * * *".into(),
                "--label-enable".into(),
                "--stop-timeout=30s".into(),
                "plex".into(),
            ],
        );
        assert_eq!(
            st,
            WatchtowerSettings {
                schedule: Some("0 0 4 * * *".into()),
                interval_secs: 86400,
                cleanup: true,
                monitor_only: false,
                label_enable: true,
                include_stopped: false
            }
        );
        assert_eq!((only, n), (vec!["plex".to_string()], true));
        let env = settings_env(
            &[
                "TZ=UTC".into(),
                "WATCHTOWER_CLEANUP=true".into(),
                "WATCHTOWER_SCHEDULE=x".into(),
            ],
            &WatchtowerSettings {
                interval_secs: 3600,
                monitor_only: true,
                ..Default::default()
            },
        );
        assert_eq!(
            env,
            [
                "TZ=UTC",
                "WATCHTOWER_POLL_INTERVAL=3600",
                "WATCHTOWER_MONITOR_ONLY=true"
            ]
        );
        assert_eq!(
            without_flags(
                &[
                    "-s".into(),
                    "x".into(),
                    "--cleanup".into(),
                    "--interval=30".into()
                ],
                &["-s", "--interval"]
            ),
            vec!["--cleanup".to_string()]
        );

        let lines: Vec<LogLine> = [
            r#"time="2026-11-28T04:00:02Z" level=info msg="Found new lscr.io/linuxserver/sonarr:latest image (9f1c2a)""#,
            r#"time="2026-11-28T04:00:03Z" level=info msg="Stopping /sonarr (1234) with SIGTERM""#,
            r#"time="2026-11-28T04:00:09Z" level=info msg="Creating /sonarr""#,
            r#"time="2026-11-28T04:00:12Z" level=info msg="Session done" Failed=0 Scanned=7 Updated=1 notify=no"#,
        ]
        .iter()
        .map(|t| LogLine { ts: String::new(), err: false, text: t.to_string() })
        .collect();
        let (runs, ups) = parse_history(&lines);
        assert_eq!(
            (runs[0].scanned, runs[0].updated, runs[0].time.as_str()),
            (7, 1, "2026-11-28T04:00:12Z")
        );
        // nickfedor/watchtower fork.
        let fork: Vec<LogLine> = [
            r#"time=2026-11-29T22:35:38Z level=info msg="Found new image" container=plex image=lscr.io/linuxserver/plex:latest new_id=abc"#,
            r#"time=2026-11-29T22:35:50Z level=info msg="Started new container" container=plex image=lscr.io/linuxserver/plex:latest new_id=def"#,
            r#"time=2026-11-29T22:35:52Z level=info msg="Update session completed" failed=0 notify=no scanned=4 skipped=0 updated=1"#,
        ]
        .iter()
        .map(|t| LogLine { ts: String::new(), err: false, text: t.to_string() })
        .collect();
        let (fr, fu) = parse_history(&fork);
        assert_eq!((fr[0].scanned, fr[0].updated, fr[0].failed, fr[0].time.as_str()), (4, 1, 0, "2026-11-29T22:35:52Z"));
        assert_eq!((fu[0].container.as_str(), fu[0].image.as_str()), ("plex", "lscr.io/linuxserver/plex:latest"));
        assert_eq!(
            (ups[0].container.as_str(), ups[0].image.as_str()),
            ("sonarr", "lscr.io/linuxserver/sonarr:latest")
        );
    }

    #[test]
    fn new_container_inputs() {
        assert_eq!(parse_port("8080:80").unwrap(), ("".into(), "8080".into(), "80/tcp".into()));
        assert_eq!(parse_port("127.0.0.1:53:53/udp").unwrap(), ("127.0.0.1".into(), "53".into(), "53/udp".into()));
        assert_eq!(parse_port("[::1]:8443:443").unwrap(), ("::1".into(), "8443".into(), "443/tcp".into()));
        assert_eq!(parse_port("9000").unwrap(), ("".into(), "".into(), "9000/tcp".into()));
        for bad in ["8000-8010:8000-8010", "x:80", "80:99999", "1.2.3:80:80", "80/icmp"] {
            assert!(parse_port(bad).is_err(), "{bad}");
        }
        for ok in ["/srv/media:/media", "/Alpha/Download:/downloads:ro", "config:/config", "/dev/dri:/dev/dri:rw,z"] {
            assert!(check_volume(ok).is_ok(), "{ok}");
        }
        for bad in ["/srv:/", "relative/path:/x", "/a/../etc:/etc", "/a:b", "/a:/b:weird", "/a"] {
            assert!(check_volume(bad).is_err(), "{bad}");
        }

        let n = proto::NewContainer {
            image: "lscr.io/linuxserver/sonarr:latest".into(),
            name: "sonarr".into(),
            ports: vec!["8989:8989".into(), "".into()],
            volumes: vec!["/Alpha/sonarr:/config".into()],
            env: vec!["PUID=1000".into(), "TZ=America/Chicago".into()],
            devices: vec!["/dev/dri".into()],
            auto_update: false,
            ..Default::default()
        };
        let b = new_container_body(&n, Some(false)).unwrap();
        assert_eq!(b["ExposedPorts"], json!({"8989/tcp": {}}));
        assert_eq!(b["HostConfig"]["PortBindings"]["8989/tcp"][0]["HostPort"], "8989");
        assert_eq!(b["HostConfig"]["Binds"], json!(["/Alpha/sonarr:/config"]));
        assert_eq!(b["HostConfig"]["RestartPolicy"]["Name"], "unless-stopped");
        assert_eq!(b["HostConfig"]["Devices"][0]["PathInContainer"], "/dev/dri");
        assert_eq!(b["Labels"][WT_LABEL], "false");
        assert!(b.get("Cmd").is_none() && b["HostConfig"].get("NetworkMode").is_none());
        // Opt-in Watchtower needs the label; default mode needs nothing; no Watchtower, no label.
        let on = proto::NewContainer { auto_update: true, ..n.clone() };
        assert_eq!(new_container_body(&on, Some(true)).unwrap()["Labels"][WT_LABEL], "true");
        assert!(new_container_body(&on, Some(false)).unwrap()["Labels"].get(WT_LABEL).is_none());
        assert!(new_container_body(&n, None).unwrap()["Labels"].get(WT_LABEL).is_none());
        assert!(new_container_body(&proto::NewContainer { env: vec!["NOVALUE".into()], ..n.clone() }, None).is_err());
        assert!(new_container_body(&proto::NewContainer { restart: "sometimes".into(), ..n }, None).is_err());
    }

    #[test]
    fn recreate_body_keeps_user_settings_only() {
        let c = json!({
            "Id": "abcdef0123456789", "Name": "/app", "Image": "sha256:old",
            "Config": {"Hostname": "abcdef012345", "Image": "app:latest", "Env": ["PATH=/usr/bin", "TZ=Europe/Sofia"], "Cmd": ["run"], "Labels": {"maintainer": "x", "mine": "1"}, "ExposedPorts": {"80/tcp": {}}},
            "HostConfig": {"NetworkMode": "media", "Binds": ["/data:/data"], "RestartPolicy": {"Name": "unless-stopped"}},
            "Mounts": [
                {"Type": "bind", "Source": "/data", "Destination": "/data", "RW": true},
                {"Type": "volume", "Name": "a".repeat(64), "Destination": "/config", "RW": true}
            ],
            "NetworkSettings": {"Networks": {"media": {"Aliases": ["abcdef012345", "app", "web"], "IPAMConfig": null, "IPAddress": "172.18.0.5"}}}
        });
        let img = json!({"Config": {"Env": ["PATH=/usr/bin"], "Cmd": ["run"], "Labels": {"maintainer": "x"}, "ExposedPorts": {"80/tcp": {}}}});
        let b = create_body(&c, Some(&img));
        assert_eq!(b["Env"], json!(["TZ=Europe/Sofia"]));
        assert!(b.get("Cmd").is_none() && b.get("Hostname").is_none());
        assert_eq!(b["Labels"], json!({"mine": "1"}));
        assert_eq!(b["ExposedPorts"], json!({}));
        assert_eq!(b["HostConfig"]["Mounts"][0]["Target"], "/config");
        assert_eq!(
            b["NetworkingConfig"]["EndpointsConfig"]["media"]["Aliases"],
            json!(["web"])
        );
        let run = run_command(&c, &user_config(&c, Some(&img)));
        assert!(
            run.contains("--restart unless-stopped")
                && run.contains("--network media")
                && run.contains("-v /data:/data")
                && run.contains("-e TZ=Europe/Sofia")
        );
    }
}

// ---------------- New containers ----------------

/// `[ip:]host:container[/proto]` (or just `container[/proto]` for a random host port).
pub fn parse_port(p: &str) -> Result<(String, String, String)> {
    let (spec, proto) = match p.rsplit_once('/') {
        Some((a, pr)) if ["tcp", "udp", "sctp"].contains(&pr) => (a, pr),
        Some(_) => bail!("port {p:?}: protocol must be tcp, udp or sctp"),
        None => (p, "tcp"),
    };
    let num = |s: &str| !s.is_empty() && s.len() <= 5 && s.chars().all(|c| c.is_ascii_digit()) && s.parse::<u32>().is_ok_and(|n| n > 0 && n < 65536);
    // IPv6 host IPs come in brackets: [::1]:8080:80
    let (ip, rest) = if let Some(r) = spec.strip_prefix('[') {
        let (ip, rest) = r.split_once("]:").with_context(|| format!("port {p:?}: bad IPv6 address"))?;
        (ip.to_string(), rest.to_string())
    } else {
        let parts: Vec<&str> = spec.split(':').collect();
        match parts.len() {
            3 => (parts[0].to_string(), format!("{}:{}", parts[1], parts[2])),
            _ => (String::new(), spec.to_string()),
        }
    };
    let (host, cont) = match rest.split_once(':') {
        Some((h, c)) => (h.to_string(), c.to_string()),
        None => (String::new(), rest),
    };
    if !num(&cont) || !(host.is_empty() || num(&host)) || ip.parse::<std::net::IpAddr>().is_err() && !ip.is_empty() {
        bail!("port {p:?}: use host:container, like 8080:80 (port ranges aren't supported)");
    }
    Ok((ip, host, format!("{cont}/{proto}")))
}

/// `source:/target[:options]` where source is an absolute host path or a volume name.
fn check_volume(v: &str) -> Result<()> {
    let parts: Vec<&str> = v.split(':').collect();
    let bad = || anyhow::anyhow!("volume {v:?}: use /host/path:/container/path or name:/container/path, optionally with :ro");
    let (src, dst, opts) = match parts.as_slice() {
        [s, d] => (*s, *d, ""),
        [s, d, o] => (*s, *d, *o),
        _ => return Err(bad()),
    };
    let path_ok = |p: &str| p.starts_with('/') && !p.split('/').any(|c| c == "..") && !p.contains('\n');
    let src_ok = path_ok(src) || proto::validate::docker_volume(src);
    let opts_ok = opts.split(',').all(|o| ["", "ro", "rw", "z", "Z", "shared", "rshared", "slave", "rslave", "private", "rprivate", "nocopy"].contains(&o));
    if !src_ok || !path_ok(dst) || dst == "/" || !opts_ok {
        return Err(bad());
    }
    Ok(())
}

/// The Docker API body for a new container.
pub fn new_container_body(n: &proto::NewContainer, label_mode: Option<bool>) -> Result<Value> {
    let mut exposed = Map::new();
    let mut bindings = Map::new();
    for p in n.ports.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        let (ip, host, key) = parse_port(p)?;
        exposed.insert(key.clone(), json!({}));
        let list = bindings.entry(key).or_insert_with(|| json!([]));
        list.as_array_mut().unwrap().push(json!({"HostIp": ip, "HostPort": host}));
    }
    let volumes: Vec<&str> = n.volumes.iter().map(|v| v.trim()).filter(|v| !v.is_empty()).collect();
    for v in &volumes {
        check_volume(v)?;
    }
    let env: Vec<&str> = n.env.iter().map(|v| v.trim_start()).filter(|v| !v.trim().is_empty()).collect();
    if let Some(bad) = env.iter().find(|e| !e.split_once('=').is_some_and(|(k, _)| !k.is_empty() && !k.contains(char::is_whitespace))) {
        bail!("environment {bad:?}: use NAME=value");
    }
    let mut labels = Map::new();
    for l in n.labels.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        let (k, v) = l.split_once('=').unwrap_or((l, ""));
        labels.insert(k.to_string(), json!(v));
    }
    // Watchtower: opt out with a label; with --label-enable it must opt in.
    match (label_mode, n.auto_update) {
        (Some(true), true) => {
            labels.insert(WT_LABEL.into(), json!("true"));
        }
        (Some(_), false) => {
            labels.insert(WT_LABEL.into(), json!("false"));
        }
        _ => {}
    }
    let mut devices = vec![];
    for d in n.devices.iter().map(|d| d.trim()).filter(|d| !d.is_empty()) {
        let mut it = d.splitn(3, ':');
        let host = it.next().unwrap_or("");
        let inside = it.next().unwrap_or(host);
        if !host.starts_with("/dev/") || !inside.starts_with("/dev/") {
            bail!("device {d:?}: use /dev/name or /dev/name:/dev/name");
        }
        devices.push(json!({"PathOnHost": host, "PathInContainer": inside, "CgroupPermissions": it.next().unwrap_or("rwm")}));
    }
    let restart = match n.restart.as_str() {
        "" => "unless-stopped",
        r @ ("no" | "always" | "unless-stopped" | "on-failure") => r,
        r => bail!("restart policy {r:?}: use no, always, unless-stopped or on-failure"),
    };
    let network = n.network.trim();
    if !network.is_empty() && !proto::validate::container_ref(network) {
        bail!("network {network:?} isn't a valid name");
    }
    let caps: Vec<&str> = n.cap_add.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).collect();
    if let Some(c) = caps.iter().find(|c| !c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')) {
        bail!("capability {c:?} isn't valid");
    }
    let mut host = json!({
        "Binds": volumes,
        "PortBindings": bindings,
        "RestartPolicy": {"Name": restart},
        "Devices": devices,
        "Privileged": n.privileged,
        "CapAdd": caps,
    });
    if !network.is_empty() {
        host["NetworkMode"] = json!(network);
    }
    let mut body = json!({
        "Image": n.image.trim(),
        "Env": env,
        "Labels": labels,
        "ExposedPorts": exposed,
        "HostConfig": host,
    });
    if !n.hostname.trim().is_empty() {
        body["Hostname"] = json!(n.hostname.trim());
    }
    if !n.user.trim().is_empty() {
        body["User"] = json!(n.user.trim());
    }
    if !n.cmd.is_empty() {
        body["Cmd"] = json!(n.cmd);
    }
    Ok(body)
}

/// Pull the image, create the container and start it; then make sure it stays up.
pub async fn create_container(e: &Engine, n: &proto::NewContainer) -> Result<String> {
    let name = n.name.trim();
    let image = n.image.trim();
    if !proto::validate::container_ref(name) {
        bail!("name {name:?}: use letters, digits, '.', '_' and '-'");
    }
    if !proto::validate::image_ref(image) {
        bail!("image {image:?} isn't a valid image reference");
    }
    if inspect(e, name).await.is_ok() {
        bail!("a container named {name} already exists");
    }
    let label_mode = find_watchtower(e).await.ok().map(|w| parse_watchtower(&strs(&w["Config"]["Env"]), &strs(&w["Config"]["Cmd"])).0.label_enable);
    let body = new_container_body(n, label_mode)?;
    // A failed pull is fine when the image is already here (built locally, or offline).
    if let Err(err) = pull(e, image).await {
        if e.get(&image_path(image)).await.is_err() {
            return Err(err);
        }
    }
    let c = e.post(&format!("/containers/create?name={name}"), Some(&body)).await?;
    let id = s(&c["Id"]);
    if let Err(err) = e.call("POST", &format!("/containers/{id}/start"), None).await {
        bail!("{name} was created but didn't start: {err:#}");
    }
    tokio::time::sleep(Duration::from_secs(if e.is_mock() { 1 } else { 4 })).await;
    let st = inspect(e, &id).await?;
    if st["State"]["Running"].as_bool() != Some(true) {
        let code = st["State"]["ExitCode"].as_i64().unwrap_or(0);
        let last = logs(e, &id, 3).await.unwrap_or_default().into_iter().map(|l| l.text).collect::<Vec<_>>().join("\n");
        bail!("{name} was created but stopped right away (exit code {code}){}", if last.is_empty() { String::new() } else { format!(":\n{last}") });
    }
    Ok(format!("{name} is running"))
}

/// Container id → name for every container, running or not (empty without Docker).
pub async fn container_names(e: &Engine) -> std::collections::HashMap<String, String> {
    let Ok(r) = e.req("GET", "/containers/json?all=1", None, Duration::from_secs(3)).await else { return Default::default() };
    let list: Value = serde_json::from_slice(&r.body).unwrap_or_default();
    list.as_array()
        .into_iter()
        .flatten()
        .map(|c| (s(&c["Id"]), c["Names"][0].as_str().unwrap_or("").trim_start_matches('/').to_string()))
        .collect()
}
