//! Podman, through its Docker-compatible API, so everything in `docker` (list,
//! details, logs, actions, shells, images) works on it unchanged.
//!
//! There is one Podman per account: the system one (root, /run/podman) and a
//! rootless one for every user that has containers (/run/user/<uid>/podman).
//! Their API sockets are socket-activated systemd units; one that isn't
//! listening yet is started (not enabled) when it's first needed.
//!
//! Containers created here are systemd services, written as Quadlet files
//! (/etc/containers/systemd, or ~/.config/containers/systemd for a user), so
//! they start at boot and can use Podman's own auto-update: with
//! `AutoUpdate=registry` set, podman-auto-update.timer pulls newer images and
//! restarts the service on them (rolling back if it fails to start).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use proto::{NewContainer, PodmanEngine, PodmanOverview};

use crate::docker::{self, Engine};

pub struct Podman {
    mock: bool,
    /// Mock: which Podmans have their auto-update timer on.
    mock_timers: Mutex<HashMap<String, bool>>,
    /// Engine id → its client (a handful at most, kept for the agent's life).
    engines: Mutex<HashMap<String, &'static Engine>>,
    pub state: docker::State,
}

/// Where to find one Podman.
struct Instance {
    id: String,
    /// name, uid
    user: Option<(String, u32)>,
    home: String,
}

impl Instance {
    fn socket(&self) -> String {
        match &self.user {
            None => "/run/podman/podman.sock".into(),
            Some((_, uid)) => format!("/run/user/{uid}/podman/podman.sock"),
        }
    }

    /// Where its Quadlet files live.
    fn quadlet_dir(&self) -> String {
        match &self.user {
            None => "/etc/containers/systemd".into(),
            Some(_) => format!("{}/.config/containers/systemd", self.home),
        }
    }

    fn name(&self) -> Option<&str> {
        self.user.as_ref().map(|u| u.0.as_str())
    }
}

fn installed() -> bool {
    ["/usr/bin/podman", "/usr/local/bin/podman"].iter().any(|p| Path::new(p).exists())
}

/// The system Podman, then each user whose systemd is running and who has
/// rootless container storage.
fn instances() -> Vec<Instance> {
    let mut out = vec![Instance { id: "podman".into(), user: None, home: "/root".into() }];
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let mut users = vec![];
    for l in passwd.lines() {
        let f: Vec<&str> = l.split(':').collect();
        let (Some(name), Some(uid), Some(home)) = (f.first(), f.get(2).and_then(|u| u.parse::<u32>().ok()), f.get(5)) else { continue };
        if uid == 0 || !proto::validate::engine_id(&format!("podman:{name}")) {
            continue;
        }
        let has_storage = Path::new(home).join(".local/share/containers/storage").is_dir();
        if has_storage && Path::new(&format!("/run/user/{uid}")).is_dir() {
            users.push(Instance { id: format!("podman:{name}"), user: Some((name.to_string(), uid)), home: home.to_string() });
        }
    }
    users.sort_by(|a, b| a.id.cmp(&b.id));
    out.extend(users);
    out
}

/// Start the API socket unit if nothing is listening yet.
async fn ensure_socket(i: &Instance) -> Result<String> {
    let sock = i.socket();
    if Path::new(&sock).exists() {
        return Ok(sock);
    }
    let mut cmd = tokio::process::Command::new("/usr/bin/systemctl");
    match &i.user {
        None => cmd.args(["start", "podman.socket"]),
        Some((name, _)) => cmd.args(["--user", "-M", &format!("{name}@"), "start", "podman.socket"]),
    };
    let out = tokio::time::timeout(Duration::from_secs(15), cmd.output()).await.context("systemctl didn't answer in time")??;
    if !out.status.success() {
        bail!("can't start podman.socket: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    for _ in 0..20 {
        if Path::new(&sock).exists() {
            return Ok(sock);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("podman.socket started but {sock} didn't appear")
}

impl Podman {
    pub fn new(mock: bool) -> Self {
        Podman { mock, mock_timers: Mutex::new(HashMap::new()), engines: Mutex::new(HashMap::new()), state: docker::State::default() }
    }

    fn ids(&self) -> Vec<(String, Option<String>)> {
        if self.mock {
            return vec![("podman".into(), None), ("podman:uosserver".into(), Some("uosserver".into()))];
        }
        instances().into_iter().map(|i| (i.id, i.user.map(|u| u.0))).collect()
    }

    /// The client for one Podman ("podman" or "podman:<user>").
    pub async fn engine(&self, id: &str) -> Result<&'static Engine> {
        if let Some(e) = self.engines.lock().unwrap().get(id) {
            return Ok(e);
        }
        let e: &'static Engine = if self.mock {
            if !self.ids().iter().any(|(i, _)| i == id) {
                bail!("no such Podman");
            }
            Box::leak(Box::new(Engine::Mock(Mutex::new(crate::mock_docker::Fake::podman(id)))))
        } else {
            if !installed() {
                bail!("Podman isn't installed");
            }
            let i = instances().into_iter().find(|i| i.id == id).context("no such Podman (no user with Podman containers by that name)")?;
            Box::leak(Box::new(Engine::Real(ensure_socket(&i).await?)))
        };
        Ok(*self.engines.lock().unwrap().entry(id.to_string()).or_insert(e))
    }

    pub async fn overview(&self) -> PodmanOverview {
        let installed = self.mock || installed();
        let mut engines = vec![];
        if installed {
            for (id, user) in self.ids() {
                let overview = match self.engine(&id).await {
                    Ok(e) => {
                        let mut o = docker::overview(e, &self.state).await;
                        o.installed = true;
                        o.watchtower = None;
                        o
                    }
                    Err(e) => proto::DockerOverview { error: Some(format!("{e:#}")), installed: true, ..Default::default() },
                };
                // A user's Podman with nothing in it isn't worth a section.
                if user.is_some() && overview.containers.is_empty() && overview.error.is_none() {
                    continue;
                }
                let (auto_update_timer, linger, low_port) = self.engine_facts(&id, user.as_deref()).await;
                engines.push(PodmanEngine { id, user, overview, auto_update_timer, linger, low_port });
            }
        }
        PodmanOverview { installed, engines }
    }
}

/// systemctl for the system, or (with `user`) inside that user's own systemd.
async fn systemctl(user: Option<&str>, args: &[&str]) -> Result<String> {
    let mut cmd = tokio::process::Command::new("/usr/bin/systemctl");
    if let Some(u) = user {
        cmd.args(["--user", "-M", &format!("{u}@")]);
    }
    cmd.args(args);
    let out = tokio::time::timeout(Duration::from_secs(120), cmd.output()).await.context("systemctl didn't answer in time")??;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("{}", if err.is_empty() { format!("systemctl {} failed", args.join(" ")) } else { err });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The lowest port an unprivileged (rootless) container may publish.
fn unprivileged_port_start() -> u16 {
    std::fs::read_to_string("/proc/sys/net/ipv4/ip_unprivileged_port_start").ok().and_then(|s| s.trim().parse().ok()).unwrap_or(1024)
}

/// One value in a Quadlet/systemd unit file: `%` doubled, and quoted when it
/// has spaces, quotes or backslashes.
fn q(v: &str) -> Result<String> {
    if v.contains(['\n', '\r']) {
        bail!("{v:?}: values can't span lines");
    }
    let v = v.replace('%', "%%");
    Ok(if v.is_empty() || v.contains(|c: char| c.is_whitespace() || "\"'\\;".contains(c)) {
        format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        v
    })
}

/// The Quadlet `.container` file for a new container.
pub fn quadlet(n: &NewContainer) -> Result<String> {
    // Same checks as for Docker (ports, volumes, env, devices, restart…).
    docker::new_container_body(n, None)?;
    let mut c = vec![format!("ContainerName={}", n.name.trim()), format!("Image={}", q(n.image.trim())?)];
    for p in n.ports.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        let (ip, host, cont) = docker::parse_port(p)?;
        let ip = if ip.contains(':') { format!("[{ip}]") } else { ip };
        let spec = match (ip.is_empty(), host.is_empty()) {
            (true, true) => cont,
            (true, false) => format!("{host}:{cont}"),
            (false, _) => format!("{ip}:{host}:{cont}"),
        };
        c.push(format!("PublishPort={spec}"));
    }
    for v in n.volumes.iter().map(|v| v.trim()).filter(|v| !v.is_empty()) {
        c.push(format!("Volume={}", q(v)?));
    }
    for e in n.env.iter().map(|e| e.trim_start()).filter(|e| !e.trim().is_empty()) {
        c.push(format!("Environment={}", q(e)?));
    }
    for l in n.labels.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        c.push(format!("Label={}", q(l)?));
    }
    for d in n.devices.iter().map(|d| d.trim()).filter(|d| !d.is_empty()) {
        c.push(format!("AddDevice={}", q(d)?));
    }
    let caps: Vec<&str> = n.cap_add.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).collect();
    if !caps.is_empty() {
        c.push(format!("AddCapability={}", caps.join(" ")));
    }
    if !n.network.trim().is_empty() {
        c.push(format!("Network={}", n.network.trim()));
    }
    if !n.hostname.trim().is_empty() {
        c.push(format!("HostName={}", q(n.hostname.trim())?));
    }
    if !n.user.trim().is_empty() {
        c.push(format!("User={}", q(n.user.trim())?));
    }
    if n.privileged {
        c.push("PodmanArgs=--privileged".into());
    }
    if n.auto_update {
        c.push("AutoUpdate=registry".into());
    }
    if !n.cmd.is_empty() {
        c.push(format!("Exec={}", n.cmd.iter().map(|a| q(a)).collect::<Result<Vec<_>>>()?.join(" ")));
    }
    // Podman has no restart policy of its own here: systemd restarts it.
    let restart = match n.restart.as_str() {
        "no" => "no",
        "on-failure" => "on-failure",
        _ => "always",
    };
    Ok(format!(
        "# Created by Server Manager.\n[Unit]\nDescription={name} container\nWants=network-online.target\nAfter=network-online.target\n\n[Container]\n{c}\n\n[Service]\nRestart={restart}\nTimeoutStartSec=900\n\n[Install]\nWantedBy=default.target\n",
        name = n.name.trim(),
        c = c.join("\n"),
    ))
}

/// The Quadlet file with AutoUpdate= set (`on`) or removed.
pub fn with_auto_update(text: &str, on: bool) -> String {
    let mut out = vec![];
    for l in text.lines() {
        if l.trim_start().starts_with("AutoUpdate=") {
            continue;
        }
        out.push(l.to_string());
        if on && l.trim() == "[Container]" {
            out.push("AutoUpdate=registry".into());
        }
    }
    out.join("\n") + "\n"
}

/// Quadlet files of a user's Podman live in their home, so they're read and written as
/// that user (runuser), never as root: a symlink they planted (say ~/.config/containers →
/// /etc, or NAME.container → /etc/shadow) could otherwise make root write, chown or leak
/// a system file.
async fn as_user(user: &str, script: &str, args: &[&str], input: Option<&str>) -> Result<String> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new("/usr/sbin/runuser")
        .args(["-u", user, "--", "/bin/sh", "-c", script, "sh"])
        .args(args)
        .current_dir("/")
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("runuser")?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(text.as_bytes()).await?;
    }
    let out = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output()).await.context("timed out")??;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn read_quadlet(user: Option<&str>, file: &Path) -> Result<String> {
    match user {
        Some(u) => as_user(u, r#"cat -- "$1""#, &[&file.to_string_lossy()], None).await,
        None => Ok(std::fs::read_to_string(file)?),
    }
}

/// Write `file` (creating its folder), replacing it in one step.
async fn write_quadlet(user: Option<&str>, file: &Path, text: &str) -> Result<()> {
    let dir = file.parent().context("bad path")?;
    match user {
        Some(u) => {
            let (d, f) = (dir.to_string_lossy(), file.to_string_lossy());
            as_user(u, r#"umask 022 && mkdir -p -- "$1" && cat > "$2.smtmp" && mv -f -- "$2.smtmp" "$2""#, &[&d, &f], Some(text)).await?;
        }
        None => {
            std::fs::create_dir_all(dir)?;
            let tmp = dir.join(format!(".{}.smtmp", file.file_name().unwrap_or_default().to_string_lossy()));
            std::fs::write(&tmp, text)?;
            std::fs::rename(&tmp, file)?;
        }
    }
    Ok(())
}

async fn remove_quadlet(user: Option<&str>, file: &Path) {
    let _ = match user {
        Some(u) => as_user(u, r#"rm -f -- "$1""#, &[&file.to_string_lossy()], None).await.map(drop),
        None => std::fs::remove_file(file).map_err(Into::into),
    };
}

impl Podman {
    fn instance(&self, id: &str) -> Result<Instance> {
        instances().into_iter().find(|i| i.id == id).context("no such Podman")
    }

    /// Timer on?, linger, lowest publishable port.
    async fn engine_facts(&self, id: &str, user: Option<&str>) -> (Option<bool>, bool, u16) {
        let low = if user.is_some() { unprivileged_port_start() } else { 0 };
        if self.mock {
            return (Some(self.mock_timers.lock().unwrap().get(id).copied().unwrap_or(false)), true, low.min(1024));
        }
        let timer = match systemctl(user, &["is-enabled", "podman-auto-update.timer"]).await {
            Ok(s) => Some(s.trim() == "enabled"),
            Err(e) => (format!("{e:#}").contains("disabled")).then_some(false),
        };
        let linger = user.is_none_or(|u| Path::new(&format!("/var/lib/systemd/linger/{u}")).exists());
        (timer, linger, low)
    }

    /// A new container as a systemd service (Quadlet), started now and at boot.
    pub async fn create(&self, id: &str, n: &NewContainer) -> Result<String> {
        let name = n.name.trim();
        if !proto::validate::container_ref(name) {
            bail!("name {name:?}: use letters, digits, '.', '_' and '-'");
        }
        if !proto::validate::image_ref(n.image.trim()) {
            bail!("image {:?} isn't a valid image reference", n.image.trim());
        }
        let text = quadlet(n)?;
        let e = self.engine(id).await?;
        if docker::inspect(e, name).await.is_ok() {
            bail!("a container named {name} already exists");
        }
        let unit = format!("{name}.service");
        if self.mock {
            let mut n = n.clone();
            n.labels.push(format!("PODMAN_SYSTEMD_UNIT={unit}"));
            if n.auto_update {
                n.labels.push("io.containers.autoupdate=registry".into());
            }
            n.restart = "no".into();
            docker::create_container(e, &n).await?;
            return Ok(format!("{name} is running as the service {unit}"));
        }
        let i = self.instance(id)?;
        if let Some(u) = i.name() {
            let low = unprivileged_port_start();
            for p in n.ports.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
                let (_, host, _) = docker::parse_port(p)?;
                if host.parse::<u16>().is_ok_and(|h| h < low) {
                    bail!("port {host}: {u}'s rootless Podman can only publish ports from {low} up (use the system Podman for lower ones)");
                }
            }
        }
        let dir = std::path::PathBuf::from(i.quadlet_dir());
        let file = dir.join(format!("{name}.container"));
        if file.exists() {
            bail!("{} already exists", file.display());
        }
        // A failed pull is fine when the image is already here.
        if let Err(err) = docker::pull(e, n.image.trim()).await {
            if e.get(&docker::image_path(n.image.trim())).await.is_err() {
                return Err(err);
            }
        }
        let user = i.name();
        write_quadlet(user, &file, &text).await.with_context(|| format!("write {}", file.display()))?;
        let started = async {
            systemctl(user, &["daemon-reload"]).await?;
            systemctl(user, &["start", &unit]).await
        }
        .await;
        if let Err(err) = started {
            remove_quadlet(user, &file).await;
            let _ = systemctl(user, &["daemon-reload"]).await;
            bail!("{name} didn't start, so its service was removed again: {err:#}");
        }
        tokio::time::sleep(Duration::from_secs(4)).await;
        let c = docker::inspect(e, name).await.with_context(|| format!("{unit} started but there's no container {name}"))?;
        if c["State"]["Running"].as_bool() != Some(true) {
            bail!("{name} was created but stopped right away; see journalctl {}-u {unit}", if user.is_some() { "--user " } else { "" });
        }
        let mut msg = format!("{name} is running as the service {unit}");
        if let Some(u) = user {
            if !Path::new(&format!("/var/lib/systemd/linger/{u}")).exists() {
                msg += &format!(". It starts at boot only once {u}'s services do: run `loginctl enable-linger {u}` for that");
            }
        }
        Ok(msg)
    }

    /// Update one container: for a Quadlet service, pull its image and restart
    /// the service (which recreates the container); otherwise recreate it like
    /// on Docker.
    pub async fn update(&self, id: &str, cname: &str, pull: bool) -> Result<String> {
        let e = self.engine(id).await?;
        let c = docker::inspect(e, cname).await?;
        let Some(unit) = docker::label(&c, "PODMAN_SYSTEMD_UNIT").map(str::to_string) else {
            return docker::recreate(e, cname, pull, |_| {}).await;
        };
        let image = c["Config"]["Image"].as_str().unwrap_or_default().to_string();
        let newer = if pull { docker::pull(e, &image).await? } else { false };
        if self.mock {
            return Ok(format!("{cname}: {}restarted {unit}", if newer { "pulled a newer image and " } else { "" }));
        }
        let user = self.instance(id)?.user.map(|u| u.0);
        systemctl(user.as_deref(), &["restart", &unit]).await?;
        tokio::time::sleep(Duration::from_secs(4)).await;
        let c = docker::inspect(e, cname).await?;
        if c["State"]["Running"].as_bool() != Some(true) {
            bail!("{unit} restarted but {cname} isn't running; see journalctl {}-u {unit}", if user.is_some() { "--user " } else { "" });
        }
        Ok(format!("{cname} {} (restarted {unit})", if newer { "is on the newer image" } else { "is up to date" }))
    }

    /// Turn Podman auto-update on or off for a Quadlet container: edits its
    /// AutoUpdate= line and restarts the service so the label takes effect.
    pub async fn set_auto_update(&self, id: &str, cname: &str, on: bool) -> Result<String> {
        let e = self.engine(id).await?;
        let c = docker::inspect(e, cname).await?;
        let unit = docker::label(&c, "PODMAN_SYSTEMD_UNIT").map(str::to_string).with_context(|| format!("{cname} isn't run by a Quadlet service, so Podman can't auto-update it"))?;
        if let Engine::Mock(f) = e {
            f.lock().unwrap().set_label(cname, "io.containers.autoupdate", on.then_some("registry"));
            return Ok(format!("Auto-update is {} for {cname}", if on { "on" } else { "off" }));
        }
        let i = self.instance(id)?;
        let stem = unit.strip_suffix(".service").unwrap_or(&unit);
        let file = Path::new(&i.quadlet_dir()).join(format!("{stem}.container"));
        let user = i.name();
        let text = read_quadlet(user, &file).await.with_context(|| format!("{unit} isn't a Quadlet in {} (its file can't be changed from here)", i.quadlet_dir()))?;
        write_quadlet(user, &file, &with_auto_update(&text, on)).await?;
        systemctl(user, &["daemon-reload"]).await?;
        systemctl(user, &["restart", &unit]).await?;
        Ok(format!("Auto-update is {} for {cname} (restarted {unit})", if on { "on" } else { "off" }))
    }

    /// podman-auto-update.timer: "on", "off" or "run" (check and update now).
    pub async fn timer(&self, id: &str, action: &str) -> Result<String> {
        if self.mock {
            if !self.ids().iter().any(|(i, _)| i == id) {
                bail!("no such Podman");
            }
            return Ok(match action {
                "run" => "Checking for newer images now; updated containers restart on their own".into(),
                a => {
                    self.mock_timers.lock().unwrap().insert(id.into(), a == "on");
                    format!("Daily auto-update is {a}")
                }
            });
        }
        let user = self.instance(id)?.user.map(|u| u.0);
        let user = user.as_deref();
        match action {
            "on" => systemctl(user, &["enable", "--now", "podman-auto-update.timer"]).await.map(|_| "Daily auto-update is on".into()),
            "off" => systemctl(user, &["disable", "--now", "podman-auto-update.timer"]).await.map(|_| "Daily auto-update is off".into()),
            "run" => systemctl(user, &["start", "--no-block", "podman-auto-update.service"]).await.map(|_| "Checking for newer images now; updated containers restart on their own".into()),
            _ => bail!("unknown action"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quadlet_file() {
        let n = NewContainer {
            image: "docker.io/openspeedtest/latest".into(),
            name: "speedtest".into(),
            ports: vec!["4000:3000".into(), "127.0.0.1:9000:9000/udp".into()],
            volumes: vec!["/srv/a b:/data:ro".into()],
            env: vec!["TZ=Europe/Sofia".into(), "MSG=50% off".into()],
            restart: "unless-stopped".into(),
            cmd: vec!["--flag".into(), "two words".into()],
            auto_update: true,
            ..Default::default()
        };
        let t = quadlet(&n).unwrap();
        assert!(t.contains("ContainerName=speedtest\nImage=docker.io/openspeedtest/latest\n"));
        assert!(t.contains("PublishPort=4000:3000/tcp\nPublishPort=127.0.0.1:9000:9000/udp\n"));
        assert!(t.contains("Volume=\"/srv/a b:/data:ro\"\n"));
        assert!(t.contains("Environment=\"MSG=50%% off\"\n"));
        assert!(t.contains("AutoUpdate=registry\n"));
        assert!(t.contains("Exec=--flag \"two words\"\n"));
        assert!(t.contains("Restart=always\n"));
        assert!(q("a\nb").is_err());
        let off = with_auto_update(&t, false);
        assert!(!off.contains("AutoUpdate"));
        assert_eq!(with_auto_update(&off, true).matches("AutoUpdate=registry").count(), 1);
    }
}
