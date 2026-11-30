//! A fake Docker engine for --mock: answers the subset of the Engine API that
//! docker.rs uses, from in-memory containers, images and volumes.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::docker::Resp;

pub struct Fake {
    pub installed: bool,
    pub running: bool,
    containers: Vec<Value>,
    images: Vec<Value>,
    volumes: Vec<Value>,
    /// Newer images "on the registry": a pull moves the tag to them.
    upstream: HashMap<String, (String, u64)>,
    seq: u64,
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

fn hex(seed: u64) -> String {
    let mut x = seed.wrapping_mul(0x9E3779B97F4A7C15) | 1;
    (0..4)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            format!("{x:016x}")
        })
        .collect()
}

fn ok(v: Value) -> Resp {
    Resp {
        status: 200,
        body: serde_json::to_vec(&v).unwrap(),
    }
}

fn err(status: u16, msg: &str) -> Resp {
    Resp {
        status,
        body: serde_json::to_vec(&json!({ "message": msg })).unwrap(),
    }
}

fn decode(q: &str) -> String {
    let b = q.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(n) = u8::from_str_radix(&q[i + 1..i + 3], 16) {
                out.push(n);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn frame(stream: u8, text: &str) -> Vec<u8> {
    let mut b = vec![stream, 0, 0, 0];
    b.extend((text.len() as u32).to_be_bytes());
    b.extend(text.as_bytes());
    b
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn ts(secs_ago: i64) -> String {
    // Good enough for fake logs: a fixed date with a moving clock.
    let t = (now() - secs_ago).rem_euclid(86400);
    format!(
        "2026-11-29T{:02}:{:02}:{:02}.000000000Z",
        t / 3600,
        t / 60 % 60,
        t % 60
    )
}

const WT_LOG: &[&str] = &[
    r#"time="2026-11-26T21:14:03+02:00" level=info msg="Watchtower 1.7.1""#,
    r#"time="2026-11-26T21:14:03+02:00" level=info msg="Using notifications: none""#,
    r#"time="2026-11-26T21:14:03+02:00" level=info msg="Checking all containers (except explicitly disabled with label)""#,
    r#"time="2026-11-26T21:14:03+02:00" level=info msg="Scheduling first run: 2026-11-27 04:00:00 +0200 EET""#,
    r#"time="2026-11-27T04:00:09+02:00" level=info msg="Session done" Failed=0 Scanned=6 Updated=0 notify=no"#,
    r#"time="2026-11-28T04:00:04+02:00" level=info msg="Found new lscr.io/linuxserver/plex:latest image (6b1d0c2f9a3e)""#,
    r#"time="2026-11-28T04:00:21+02:00" level=info msg="Stopping /plex (8a7f63e4c1d2) with SIGTERM""#,
    r#"time="2026-11-28T04:00:26+02:00" level=info msg="Creating /plex""#,
    r#"time="2026-11-28T04:00:28+02:00" level=info msg="Removing image 3c9b1e7d0a55""#,
    r#"time="2026-11-28T04:00:28+02:00" level=info msg="Session done" Failed=0 Scanned=6 Updated=1 notify=no"#,
    r#"time="2026-11-29T04:00:07+02:00" level=info msg="Session done" Failed=0 Scanned=6 Updated=0 notify=no"#,
];

impl Fake {
    pub fn new() -> Self {
        let mut f = Fake {
            installed: std::env::var_os("SM_MOCK_NO_DOCKER").is_none(),
            running: true,
            containers: vec![],
            images: vec![],
            volumes: vec![],
            upstream: HashMap::new(),
            seq: 1,
        };
        let lsio_env = json!([
            "PATH=/lsiopy/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            "HOME=/root",
            "LANGUAGE=en_US.UTF-8",
            "TERM=xterm",
            "S6_VERBOSITY=1"
        ]);
        let img = |f: &mut Fake, tags: &[&str], size_mb: u64, cfg: Value| -> String {
            f.seq += 1;
            let id = format!("sha256:{}", hex(f.seq));
            f.images.push(json!({"Id": id, "RepoTags": tags, "Size": size_mb << 20, "Created": now() - (f.seq as i64) * 86400 * 3, "Config": cfg}));
            id
        };
        img(
            &mut f,
            &["lscr.io/linuxserver/plex:latest"],
            382,
            json!({"Env": lsio_env, "Labels": {"maintainer": "thelamecraft"}, "ExposedPorts": {"32400/tcp": {}}, "Volumes": {"/config": {}}, "Entrypoint": ["/init"]}),
        );
        img(
            &mut f,
            &["lscr.io/linuxserver/sonarr:latest"],
            211,
            json!({"Env": lsio_env, "Labels": {"maintainer": "thelamecraft"}, "ExposedPorts": {"8989/tcp": {}}, "Volumes": {"/config": {}}, "Entrypoint": ["/init"]}),
        );
        let radarr_old = img(
            &mut f,
            &[],
            204,
            json!({"Env": lsio_env, "Labels": {"maintainer": "thelamecraft"}, "ExposedPorts": {"7878/tcp": {}}, "Volumes": {"/config": {}}, "Entrypoint": ["/init"]}),
        );
        img(
            &mut f,
            &["lscr.io/linuxserver/radarr:latest"],
            206,
            json!({"Env": lsio_env, "Labels": {"maintainer": "thelamecraft"}, "ExposedPorts": {"7878/tcp": {}}, "Volumes": {"/config": {}}, "Entrypoint": ["/init"]}),
        );
        img(
            &mut f,
            &["ghcr.io/home-assistant/home-assistant:stable"],
            1730,
            json!({"Env": ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", "LANG=C.UTF-8"], "Entrypoint": ["/init"]}),
        );
        img(
            &mut f,
            &["nickfedor/watchtower:latest"],
            15,
            json!({"Env": ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"], "Labels": {"com.centurylinklabs.watchtower": "true"}, "Entrypoint": ["/watchtower"], "ExposedPorts": {"8080/tcp": {}}}),
        );
        img(
            &mut f,
            &["postgres:16.4"],
            432,
            json!({"Env": ["PATH=/usr/lib/postgresql/16/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", "PG_MAJOR=16", "PGDATA=/var/lib/postgresql/data"], "Cmd": ["postgres"], "Entrypoint": ["docker-entrypoint.sh"], "ExposedPorts": {"5432/tcp": {}}, "Volumes": {"/var/lib/postgresql/data": {}}, "StopSignal": "SIGINT"}),
        );
        img(
            &mut f,
            &["redis:7-alpine"],
            41,
            json!({"Env": ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"], "Cmd": ["redis-server"], "ExposedPorts": {"6379/tcp": {}}, "Volumes": {"/data": {}}}),
        );
        img(
            &mut f,
            &["nginx:1.27-alpine"],
            48,
            json!({"Env": ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"], "Cmd": ["nginx", "-g", "daemon off;"], "ExposedPorts": {"80/tcp": {}}}),
        );
        img(&mut f, &[], 251, json!({}));
        f.upstream
            .insert("lscr.io/linuxserver/sonarr:latest".into(), (hex(900), 214));

        let tz = "TZ=Europe/Sofia";
        let mk = |f: &mut Fake, name: &str, body: Value, run: bool| {
            let id = f.create(name, &body).unwrap();
            let c = f.find_mut(&id).unwrap();
            c["State"]["Running"] = json!(run);
            c["State"]["Status"] = json!(if run { "running" } else { "exited" });
            if !run {
                c["State"]["ExitCode"] = json!(0);
            }
        };
        mk(
            &mut f,
            "plex",
            json!({"Image": "lscr.io/linuxserver/plex:latest", "Env": [tz, "PUID=1000", "PGID=1000", "VERSION=docker"], "HostConfig": {"NetworkMode": "host", "Binds": ["/Alpha/Archive/Media:/media:ro", "/opt/docker/plex:/config"], "RestartPolicy": {"Name": "unless-stopped"}, "Devices": [{"PathOnHost": "/dev/dri", "PathInContainer": "/dev/dri", "CgroupPermissions": "rwm"}]}}),
            true,
        );
        f.network("media");
        mk(
            &mut f,
            "sonarr",
            json!({"Image": "lscr.io/linuxserver/sonarr:latest", "Env": [tz, "PUID=1000", "PGID=1000"], "HostConfig": {"NetworkMode": "media", "Binds": ["/opt/docker/sonarr:/config", "/Alpha/Download:/downloads", "/Alpha/Archive/Media/TV:/tv"], "PortBindings": {"8989/tcp": [{"HostIp": "", "HostPort": "8989"}]}, "RestartPolicy": {"Name": "unless-stopped"}}}),
            true,
        );
        mk(
            &mut f,
            "radarr",
            json!({"Image": "lscr.io/linuxserver/radarr:latest", "Env": [tz, "PUID=1000", "PGID=1000"], "HostConfig": {"NetworkMode": "media", "Binds": ["/opt/docker/radarr:/config", "/Alpha/Download:/downloads", "/Alpha/Archive/Media/Movies:/movies"], "PortBindings": {"7878/tcp": [{"HostIp": "", "HostPort": "7878"}]}, "RestartPolicy": {"Name": "unless-stopped"}}}),
            true,
        );
        // radarr still runs the image from before the last pull.
        let r = f.find_mut("radarr").unwrap();
        r["Image"] = json!(radarr_old);
        mk(
            &mut f,
            "homeassistant",
            json!({"Image": "ghcr.io/home-assistant/home-assistant:stable", "Env": [tz], "Labels": {"com.centurylinklabs.watchtower.enable": "false"}, "HostConfig": {"NetworkMode": "host", "Privileged": true, "Binds": ["/opt/docker/homeassistant:/config", "/run/dbus:/run/dbus:ro"], "RestartPolicy": {"Name": "unless-stopped"}}}),
            true,
        );
        mk(
            &mut f,
            "watchtower",
            json!({"Image": "nickfedor/watchtower:latest", "Env": [tz], "Cmd": ["--schedule", "0 0 4 * * *", "--cleanup"], "HostConfig": {"Binds": ["/var/run/docker.sock:/var/run/docker.sock"], "RestartPolicy": {"Name": "unless-stopped"}}}),
            true,
        );
        mk(
            &mut f,
            "postgres",
            json!({"Image": "postgres:16.4", "Env": ["POSTGRES_PASSWORD=hunter2", "POSTGRES_USER=app"], "Labels": {"com.docker.compose.project": "app", "com.docker.compose.service": "db", "com.docker.compose.project.working_dir": "/srv/app"}, "HostConfig": {"NetworkMode": "media", "RestartPolicy": {"Name": "always"}}}),
            true,
        );
        mk(
            &mut f,
            "redis-test",
            json!({"Image": "redis:7-alpine@sha256:c35af3bbcef51a62c8bae5a9a563c6f1b60d7ebaea4cb5a3ccbcc157580ae098", "HostConfig": {"RestartPolicy": {"Name": "no"}}}),
            false,
        );
        f.seq += 1;
        let orphan = hex(f.seq);
        f.volumes.push(json!({"Name": orphan, "Driver": "local", "Mountpoint": format!("/var/lib/docker/volumes/{orphan}/_data"), "CreatedAt": "2026-09-02T10:11:12+03:00", "Size": 734003200u64}));
        f.volumes.push(json!({"Name": "portainer_data", "Driver": "local", "Mountpoint": "/var/lib/docker/volumes/portainer_data/_data", "CreatedAt": "2025-04-18T19:03:44+03:00", "Size": 1258291u64}));
        f
    }

    /// A Podman for the mock: the system one runs a speed test, the
    /// `uosserver` user's one runs UniFi OS.
    pub fn podman(id: &str) -> Self {
        let mut f = Fake { installed: true, running: true, containers: vec![], images: vec![], volumes: vec![], upstream: HashMap::new(), seq: 500 };
        let add = |f: &mut Fake, tag: &str, size_mb: u64, cfg: Value, name: &str, body: Value| {
            f.seq += 1;
            f.images.push(json!({"Id": format!("sha256:{}", hex(f.seq)), "RepoTags": [tag], "Size": size_mb << 20, "Created": now() - 86400 * 9, "Config": cfg}));
            let id = f.create(name, &body).unwrap();
            let c = f.find_mut(&id).unwrap();
            c["State"]["Running"] = json!(true);
            c["State"]["Status"] = json!("running");
        };
        if id == "podman" {
            add(&mut f, "docker.io/openspeedtest/latest:latest", 52, json!({"Env": ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"], "ExposedPorts": {"3000/tcp": {}}}),
                "speedtest", json!({"Image": "docker.io/openspeedtest/latest:latest", "Labels": {"PODMAN_SYSTEMD_UNIT": "speedtest.service", "io.containers.autoupdate": "registry"}, "HostConfig": {"PortBindings": {"3000/tcp": [{"HostIp": "", "HostPort": "4000"}]}, "RestartPolicy": {"Name": "always"}}}));
        } else {
            add(&mut f, "localhost/uosserver:0.0.54", 1840, json!({"Env": ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", "container=podman"], "Entrypoint": ["/sbin/init"], "ExposedPorts": {"443/tcp": {}, "8443/tcp": {}}}),
                "uosserver", json!({"Image": "localhost/uosserver:0.0.54", "HostConfig": {"NetworkMode": "pasta", "PortBindings": {"443/tcp": [{"HostIp": "", "HostPort": "11443"}], "8080/tcp": [{"HostIp": "", "HostPort": "8080"}]}, "RestartPolicy": {"Name": "no"}}}));
        }
        f
    }

    /// Set or clear a container label (the mock's stand-in for recreating it).
    pub fn set_label(&mut self, r: &str, k: &str, v: Option<&str>) -> bool {
        let Some(c) = self.find_mut(r) else { return false };
        if !c["Config"]["Labels"].is_object() {
            c["Config"]["Labels"] = json!({});
        }
        let l = c["Config"]["Labels"].as_object_mut().unwrap();
        match v {
            Some(v) => l.insert(k.into(), json!(v)),
            None => l.remove(k),
        };
        true
    }

    fn network(&mut self, _name: &str) {}

    /// Distroless images (like Watchtower's) have no shell to exec.
    pub fn has_shell(&self, id: &str) -> bool {
        self.find(id).is_some_and(|c| !s(&c["Config"]["Image"]).contains("watchtower"))
    }

    fn find(&self, r: &str) -> Option<&Value> {
        self.containers
            .iter()
            .find(|c| s(&c["Name"]) == format!("/{r}") || s(&c["Id"]).starts_with(r))
    }

    fn find_mut(&mut self, r: &str) -> Option<&mut Value> {
        let r = r.to_string();
        self.containers
            .iter_mut()
            .find(|c| s(&c["Name"]) == format!("/{r}") || s(&c["Id"]).starts_with(&r))
    }

    fn image(&self, r: &str) -> Option<&Value> {
        let bare = r.split('@').next().unwrap_or(r);
        let with_tag = if bare.rsplit('/').next().is_some_and(|l| l.contains(':')) {
            bare.to_string()
        } else {
            format!("{bare}:latest")
        };
        self.images.iter().find(|i| {
            let id = s(&i["Id"]);
            id == r
                || id
                    .trim_start_matches("sha256:")
                    .starts_with(r.trim_start_matches("sha256:"))
                    && r.len() >= 12
                || i["RepoTags"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|t| s(t) == with_tag)
        })
    }

    fn used(&self, image_id: &str) -> bool {
        self.containers.iter().any(|c| s(&c["Image"]) == image_id)
    }

    /// What `docker create` stores: the image's defaults merged with the request.
    fn create(&mut self, name: &str, body: &Value) -> Result<String, Resp> {
        if self.find(name).is_some()
            || self
                .containers
                .iter()
                .any(|c| s(&c["Name"]) == format!("/{name}"))
        {
            return Err(err(
                409,
                &format!("Conflict. The container name \"/{name}\" is already in use"),
            ));
        }
        let image_ref = s(&body["Image"]);
        let Some(img) = self.image(&image_ref).cloned() else {
            return Err(err(404, &format!("No such image: {image_ref}")));
        };
        let ic = &img["Config"];
        self.seq += 1;
        let id = hex(self.seq);
        let mut env: Vec<String> = ic["Env"].as_array().into_iter().flatten().map(s).collect();
        for kv in body["Env"].as_array().into_iter().flatten().map(s) {
            let k = kv.split('=').next().unwrap_or("").to_string();
            env.retain(|e| e.split('=').next() != Some(&k));
            env.push(kv);
        }
        let mut labels = ic["Labels"].as_object().cloned().unwrap_or_default();
        labels.extend(body["Labels"].as_object().cloned().unwrap_or_default());
        let mut exposed = ic["ExposedPorts"].as_object().cloned().unwrap_or_default();
        exposed.extend(
            body["ExposedPorts"]
                .as_object()
                .cloned()
                .unwrap_or_default(),
        );
        let pick = |k: &str| {
            if body[k].is_null() {
                ic[k].clone()
            } else {
                body[k].clone()
            }
        };
        let host = if body["HostConfig"].is_null() {
            json!({})
        } else {
            body["HostConfig"].clone()
        };
        let mut host = host;
        if host["NetworkMode"].is_null() {
            host["NetworkMode"] = json!("bridge");
        }
        // Mounts: binds, explicit mounts, and anonymous volumes for the image's VOLUMEs.
        let mut mounts = vec![];
        let mut targets = vec![];
        for b in host["Binds"].as_array().into_iter().flatten().map(s) {
            let p: Vec<&str> = b.split(':').collect();
            targets.push(p.get(1).unwrap_or(&"").to_string());
            let named = !p[0].starts_with('/');
            mounts.push(json!({"Type": if named { "volume" } else { "bind" }, "Name": if named { p[0] } else { "" }, "Source": p[0], "Destination": p.get(1).unwrap_or(&""), "RW": p.get(2) != Some(&"ro")}));
        }
        for m in host["Mounts"].as_array().into_iter().flatten() {
            targets.push(s(&m["Target"]));
            mounts.push(json!({"Type": s(&m["Type"]), "Name": s(&m["Source"]), "Source": format!("/var/lib/docker/volumes/{}/_data", s(&m["Source"])), "Destination": s(&m["Target"]), "RW": m["ReadOnly"].as_bool() != Some(true)}));
        }
        for (dest, _) in ic["Volumes"].as_object().into_iter().flatten() {
            if !targets.contains(dest) {
                self.seq += 1;
                let v = hex(self.seq);
                self.volumes.push(json!({"Name": v, "Driver": "local", "Mountpoint": format!("/var/lib/docker/volumes/{v}/_data"), "CreatedAt": "2026-11-29T10:00:00+02:00", "Size": 52428800u64}));
                mounts.push(json!({"Type": "volume", "Name": v, "Source": format!("/var/lib/docker/volumes/{v}/_data"), "Destination": dest, "RW": true}));
            }
        }
        let mode = s(&host["NetworkMode"]);
        let mut nets = Map::new();
        let eps = body["NetworkingConfig"]["EndpointsConfig"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let wanted: Vec<String> = if mode == "host" || mode == "none" {
            vec![]
        } else if eps.is_empty() {
            vec![mode.clone()]
        } else {
            eps.keys().cloned().collect()
        };
        for (i, n) in wanted.iter().enumerate() {
            let mut aliases = vec![json!(id[..12].to_string()), json!(name)];
            aliases.extend(
                eps.get(n)
                    .and_then(|e| e["Aliases"].as_array())
                    .cloned()
                    .unwrap_or_default(),
            );
            nets.insert(n.clone(), json!({"Aliases": if n == "bridge" { json!(null) } else { json!(aliases) }, "IPAMConfig": null, "Links": null, "IPAddress": format!("172.{}.0.{}", if n == "bridge" { 17 } else { 18 }, (self.seq % 200) as usize + 2 + i)}));
        }
        let c = json!({
            "Id": id,
            "Name": format!("/{name}"),
            "Created": now(),
            "Image": img["Id"],
            "RestartCount": 0,
            "State": {"Status": "created", "Running": false, "Restarting": false, "StartedAt": "0001-01-01T00:00:00Z", "ExitCode": 0},
            "Config": {
                "Hostname": if mode == "host" { json!("alpha") } else { json!(id[..12].to_string()) },
                "Image": image_ref,
                "Env": env,
                "Cmd": pick("Cmd"),
                "Entrypoint": pick("Entrypoint"),
                "Labels": labels,
                "ExposedPorts": exposed,
                "Volumes": ic["Volumes"].clone(),
                "WorkingDir": pick("WorkingDir"),
                "StopSignal": pick("StopSignal"),
                "Tty": false,
            },
            "HostConfig": host,
            "Mounts": mounts,
            "NetworkSettings": {"Networks": nets},
        });
        self.containers.push(c);
        Ok(id)
    }

    fn summary(&self, c: &Value) -> Value {
        let running = c["State"]["Running"].as_bool() == Some(true);
        let mut ports = vec![];
        if s(&c["HostConfig"]["NetworkMode"]) != "host" {
            for (p, binds) in c["HostConfig"]["PortBindings"]
                .as_object()
                .into_iter()
                .flatten()
            {
                let (num, proto) = p.split_once('/').unwrap_or((p, "tcp"));
                for b in binds.as_array().into_iter().flatten() {
                    for ip in ["0.0.0.0", "::"] {
                        ports.push(json!({"IP": ip, "PrivatePort": num.parse::<u64>().unwrap_or(0), "PublicPort": s(&b["HostPort"]).parse::<u64>().unwrap_or(0), "Type": proto}));
                    }
                }
            }
        }
        let age = now() - c["Created"].as_i64().unwrap_or(now());
        let up = if age < 3600 {
            format!("{} minutes", (age / 60).max(1))
        } else {
            "3 days".into()
        };
        json!({
            "Id": c["Id"],
            "Names": [c["Name"]],
            "Image": c["Config"]["Image"],
            "ImageID": c["Image"],
            "Created": c["Created"],
            "State": c["State"]["Status"],
            "Status": if running { format!("Up {up}") } else { format!("Exited ({}) 2 days ago", c["State"]["ExitCode"].as_i64().unwrap_or(0)) },
            "Ports": ports,
            "Mounts": c["Mounts"],
        })
    }

    fn logs(&self, c: &Value, tail: usize) -> Vec<u8> {
        let name = s(&c["Name"]);
        let mut lines: Vec<(u8, String)> = vec![];
        if name == "/watchtower" {
            lines = WT_LOG
                .iter()
                .map(|l| (2u8, format!("2026-11-29T10:00:00.000000000Z {l}")))
                .collect();
        } else {
            let base = [
                "[migrations] started",
                "[migrations] no migrations found",
                "───────────────────────────────────────",
                "      ██╗     ███████╗██╗ ██████╗",
                "[custom-init] No custom files found, skipping...",
                "Starting services…",
                "[ls.io-init] done.",
            ];
            for (i, l) in base.iter().enumerate() {
                lines.push((1, format!("{} {l}", ts(9000 - i as i64))));
            }
            for i in 0..60 {
                let (st, t) = match i % 9 {
                    4 => (2, format!("[Warn] HttpClient: Request timed out after 30s (attempt {})", i / 9 + 1)),
                    7 => (1, "[Info] RssSyncService: RSS Sync Completed. Reports found: 100, Reports grabbed: 0".to_string()),
                    _ => (1, format!("[Info] {}: Processing {} items", if i % 2 == 0 { "Scheduler" } else { "DiskScanService" }, i * 7 % 23 + 1)),
                };
                lines.push((st, format!("{} {t}", ts(3000 - i * 45))));
            }
        }
        let n = lines.len();
        lines
            .into_iter()
            .skip(n.saturating_sub(tail))
            .flat_map(|(st, l)| frame(st, &format!("{l}\n")))
            .collect()
    }

    pub fn handle(&mut self, method: &str, full: &str, body: Option<&Value>) -> Resp {
        if !self.installed || !self.running {
            return err(599, "can't reach Docker (is it installed and running?)");
        }
        let (path, qs) = full.split_once('?').unwrap_or((full, ""));
        let q: HashMap<String, String> = qs
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.to_string(), decode(v)))
            .collect();
        let body = body.cloned().unwrap_or(Value::Null);
        let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match (method, seg.as_slice()) {
            ("GET", ["version"]) => ok(json!({"Version": "28.5.1", "ApiVersion": "1.51"})),
            ("GET", ["info"]) => ok(
                json!({"Driver": "overlay2", "DockerRootDir": "/var/lib/docker", "Images": self.images.len()}),
            ),
            ("GET", ["containers", "json"]) => ok(Value::Array(
                self.containers.iter().map(|c| self.summary(c)).collect(),
            )),
            ("POST", ["containers", "create"]) => {
                match self.create(q.get("name").map(String::as_str).unwrap_or("x"), &body) {
                    Ok(id) => ok(json!({"Id": id, "Warnings": []})),
                    Err(r) => r,
                }
            }
            ("GET", ["containers", id, "json"]) => self
                .find(id)
                .cloned()
                .map(ok)
                .unwrap_or_else(|| err(404, &format!("No such container: {id}"))),
            ("GET", ["containers", id, "logs"]) => match self.find(id) {
                Some(c) => Resp {
                    status: 200,
                    body: self.logs(c, q.get("tail").and_then(|t| t.parse().ok()).unwrap_or(100)),
                },
                None => err(404, "No such container"),
            },
            (
                "POST",
                [
                    "containers",
                    id,
                    op @ ("start" | "stop" | "restart" | "kill"),
                ],
            ) => {
                let Some(c) = self.find_mut(id) else {
                    return err(404, "No such container");
                };
                let run = *op == "start" || *op == "restart";
                if *op == "start" && c["State"]["Running"].as_bool() == Some(true) {
                    return Resp {
                        status: 304,
                        body: vec![],
                    };
                }
                c["State"]["Running"] = json!(run);
                c["State"]["Status"] = json!(if run { "running" } else { "exited" });
                if run {
                    c["Created"] = json!(now());
                }
                Resp {
                    status: 204,
                    body: vec![],
                }
            }
            ("POST", ["containers", id, "rename"]) => {
                let new = q.get("name").cloned().unwrap_or_default();
                if self.find(&new).is_some() {
                    return err(409, "name in use");
                }
                let Some(c) = self.find_mut(id) else {
                    return err(404, "No such container");
                };
                c["Name"] = json!(format!("/{new}"));
                Resp {
                    status: 204,
                    body: vec![],
                }
            }
            ("DELETE", ["containers", id]) => {
                let Some(c) = self.find(id) else {
                    return err(404, "No such container");
                };
                if c["State"]["Running"].as_bool() == Some(true)
                    && q.get("force").map(String::as_str) != Some("1")
                {
                    return err(
                        409,
                        "You cannot remove a running container. Stop the container before attempting removal or force remove",
                    );
                }
                let cid = s(&c["Id"]);
                self.containers.retain(|c| s(&c["Id"]) != cid);
                Resp {
                    status: 204,
                    body: vec![],
                }
            }
            ("POST", ["containers", id, "exec"]) => match self.find(id) {
                Some(_) => ok(json!({"Id": hex(now() as u64)})),
                None => err(404, "No such container"),
            },
            ("POST", ["exec", _, "start"]) => {
                let n = self
                    .containers
                    .iter()
                    .filter(|c| {
                        c["Config"]["Labels"]["com.centurylinklabs.watchtower.enable"] != "false"
                    })
                    .count();
                let t = "2026-11-29T12:00:00+02:00";
                let out = [
                    format!(r#"time="{t}" level=info msg="Watchtower 1.7.1""#),
                    format!(r#"time="{t}" level=info msg="Running a one time update.""#),
                    format!(
                        r#"time="{t}" level=info msg="Session done" Failed=0 Scanned={n} Updated=0 notify=no"#
                    ),
                ];
                Resp {
                    status: 200,
                    body: out
                        .iter()
                        .flat_map(|l| frame(2, &format!("{l}\n")))
                        .collect(),
                }
            }
            ("GET", ["images", "json"]) => ok(Value::Array(
                self.images
                    .iter()
                    .map(|i| {
                        let mut i = i.clone();
                        i.as_object_mut().unwrap().remove("Config");
                        i
                    })
                    .collect(),
            )),
            ("POST", ["images", "create"]) => {
                let r = format!(
                    "{}:{}",
                    q.get("fromImage").cloned().unwrap_or_default(),
                    q.get("tag").cloned().unwrap_or("latest".into())
                );
                if r.contains("private") {
                    return ok(
                        json!({"error": "pull access denied, repository does not exist or may require 'docker login'"}),
                    );
                }
                let (new_id, size) = match self.upstream.remove(&r) {
                    Some((id, size)) => (format!("sha256:{id}"), size),
                    None if self.image(&r).is_none() => (format!("sha256:{}", hex(r.len() as u64 * 7919)), 16),
                    None => return Resp { status: 200, body: format!("{{\"status\":\"Pulling from {r}\"}}\n{{\"status\":\"Status: Image is up to date for {r}\"}}\n").into_bytes() },
                };
                let cfg = self.image(&r).map(|i| i["Config"].clone()).unwrap_or(if r.contains("watchtower") {
                    json!({"Labels": {"com.centurylinklabs.watchtower": "true"}, "Entrypoint": ["/watchtower"]})
                } else {
                    json!({"Env": ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"], "Cmd": ["/init"]})
                });
                for i in &mut self.images {
                    if let Some(tags) = i["RepoTags"].as_array_mut() {
                        tags.retain(|t| s(t) != r);
                    }
                }
                self.images.push(json!({"Id": new_id, "RepoTags": [r], "Size": size << 20, "Created": now(), "Config": cfg}));
                Resp { status: 200, body: format!("{{\"status\":\"Pulling from {r}\"}}\n{{\"status\":\"Status: Downloaded newer image for {r}\"}}\n").into_bytes() }
            }
            ("POST", ["images", "prune"]) => {
                let all = q.get("filters").is_some_and(|f| f.contains("false"));
                let (gone, keep): (Vec<Value>, Vec<Value>) =
                    std::mem::take(&mut self.images).into_iter().partition(|i| {
                        !self.used(&s(&i["Id"]))
                            && (all || i["RepoTags"].as_array().is_none_or(|t| t.is_empty()))
                    });
                self.images = keep;
                ok(
                    json!({"ImagesDeleted": gone.iter().map(|i| json!({"Deleted": i["Id"]})).collect::<Vec<_>>(), "SpaceReclaimed": gone.iter().map(|i| i["Size"].as_u64().unwrap_or(0)).sum::<u64>()}),
                )
            }
            ("GET", ["images", rest @ .., "json"]) => {
                let r = rest.join("/");
                self.image(&r)
                    .cloned()
                    .map(ok)
                    .unwrap_or_else(|| err(404, &format!("No such image: {r}")))
            }
            ("DELETE", ["images", id]) => {
                let Some(i) = self.image(id).cloned() else {
                    return err(404, "No such image");
                };
                if let Some(c) = self.containers.iter().find(|c| c["Image"] == i["Id"]) {
                    return err(
                        409,
                        &format!(
                            "conflict: unable to delete {} - image is being used by container {}",
                            crate::docker::short(id),
                            s(&c["Name"]).trim_start_matches('/')
                        ),
                    );
                }
                self.images.retain(|x| x["Id"] != i["Id"]);
                ok(json!([{"Deleted": i["Id"]}]))
            }
            ("GET", ["system", "df"]) => ok(json!({"Volumes": self.volumes.iter().map(|v| {
                let n = s(&v["Name"]);
                let refs = self.containers.iter().filter(|c| c["Mounts"].as_array().into_iter().flatten().any(|m| s(&m["Name"]) == n)).count();
                json!({"Name": n, "Driver": v["Driver"], "Mountpoint": v["Mountpoint"], "CreatedAt": v["CreatedAt"], "UsageData": {"Size": v["Size"], "RefCount": refs}})
            }).collect::<Vec<_>>()})),
            ("DELETE", ["volumes", name]) => {
                if self.containers.iter().any(|c| {
                    c["Mounts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|m| s(&m["Name"]) == *name)
                }) {
                    return err(409, &format!("remove {name}: volume is in use"));
                }
                self.volumes.retain(|v| s(&v["Name"]) != *name);
                Resp {
                    status: 204,
                    body: vec![],
                }
            }
            ("POST", ["volumes", "prune"]) => {
                let used: Vec<String> = self
                    .containers
                    .iter()
                    .flat_map(|c| c["Mounts"].as_array().cloned().unwrap_or_default())
                    .map(|m| s(&m["Name"]))
                    .collect();
                let (gone, keep): (Vec<Value>, Vec<Value>) = std::mem::take(&mut self.volumes)
                    .into_iter()
                    .partition(|v| {
                        let n = s(&v["Name"]);
                        n.len() == 64 && !used.contains(&n)
                    });
                self.volumes = keep;
                ok(
                    json!({"VolumesDeleted": gone.iter().map(|v| v["Name"].clone()).collect::<Vec<_>>(), "SpaceReclaimed": gone.iter().map(|v| v["Size"].as_u64().unwrap_or(0)).sum::<u64>()}),
                )
            }
            _ => err(404, &format!("mock: no route for {method} {path}")),
        }
    }
}

/// A tiny pretend shell for the terminal in --mock.
pub struct MockShell {
    name: String,
    host: String,
    cwd: String,
    line: String,
    esc: u8,
}

impl MockShell {
    pub fn new(name: &str, host: &str) -> Self {
        MockShell { name: name.into(), host: host.into(), cwd: "/".into(), line: String::new(), esc: 0 }
    }

    fn prompt(&self) -> String {
        format!("\x1b[1;32mroot@{}\x1b[0m:\x1b[1;34m{}\x1b[0m# ", self.host, self.cwd)
    }

    pub fn banner(&self) -> Vec<u8> {
        format!("\x1b[2mMock shell in {} (try ls, cd, pwd, ps, uname -a, exit)\x1b[0m\r\n{}", self.name, self.prompt()).into_bytes()
    }

    /// Feed keystrokes; returns what to print and, when the shell ended, its exit code.
    pub fn input(&mut self, d: &[u8]) -> (Vec<u8>, Option<i32>) {
        let mut out = String::new();
        for ch in String::from_utf8_lossy(d).chars() {
            // Swallow escape sequences (arrow keys etc.).
            if self.esc == 1 {
                self.esc = if ch == '[' || ch == 'O' { 2 } else { 0 };
                continue;
            }
            if self.esc == 2 {
                if ch.is_ascii_alphabetic() || ch == '~' {
                    self.esc = 0;
                }
                continue;
            }
            match ch {
                '\x1b' => self.esc = 1,
                '\r' | '\n' => {
                    out.push_str("\r\n");
                    let cmd = std::mem::take(&mut self.line);
                    match self.run(cmd.trim()) {
                        Err(code) => return (out.into_bytes(), Some(code)),
                        Ok(t) if !t.is_empty() => {
                            out.push_str(&t.replace('\n', "\r\n"));
                            out.push_str("\r\n");
                        }
                        Ok(_) => {}
                    }
                    out.push_str(&self.prompt());
                }
                '\x7f' | '\x08' => {
                    if self.line.pop().is_some() {
                        out.push_str("\x08 \x08");
                    }
                }
                '\x03' => {
                    self.line.clear();
                    out.push_str("^C\r\n");
                    out.push_str(&self.prompt());
                }
                '\x04' if self.line.is_empty() => return ((out + "exit\r\n").into_bytes(), Some(0)),
                '\x0c' => {
                    out.push_str("\x1b[H\x1b[2J");
                    out.push_str(&self.prompt());
                    out.push_str(&self.line);
                }
                c if !c.is_control() => {
                    self.line.push(c);
                    out.push(c);
                }
                _ => {}
            }
        }
        (out.into_bytes(), None)
    }

    fn run(&mut self, cmd: &str) -> Result<String, i32> {
        let (prog, arg) = cmd.split_once(' ').map(|(a, b)| (a, b.trim())).unwrap_or((cmd, ""));
        Ok(match prog {
            "" => String::new(),
            "exit" => return Err(arg.parse().unwrap_or(0)),
            "pwd" => self.cwd.clone(),
            "whoami" => "root".into(),
            "hostname" => self.host.clone(),
            "echo" => arg.to_string(),
            "uname" => if arg.contains('a') { "Linux alpha 6.17.0-8-generic #8-Ubuntu SMP PREEMPT_DYNAMIC x86_64 GNU/Linux".into() } else { "Linux".into() },
            "cd" => {
                let to = if arg.is_empty() || arg == "~" { "/root".to_string() } else if arg.starts_with('/') { arg.to_string() } else if arg == ".." { self.cwd.rsplit_once('/').map(|(p, _)| if p.is_empty() { "/".to_string() } else { p.to_string() }).unwrap_or("/".into()) } else { format!("{}/{arg}", self.cwd.trim_end_matches('/')) };
                if ["/", "/root", "/config", "/etc", "/tmp", "/var", "/usr", "/data", "/downloads"].contains(&to.as_str()) {
                    self.cwd = to;
                    String::new()
                } else {
                    format!("sh: cd: can't cd to {arg}: No such file or directory")
                }
            }
            "ls" => match self.cwd.as_str() {
                "/" => "\x1b[1;34mbin  config  dev  etc  home  lib  proc  root  run  sys  tmp  usr  var\x1b[0m".into(),
                "/config" => format!("\x1b[1;34mBackups  logs\x1b[0m  config.xml  {}.db  {}.db-wal", self.name, self.name),
                "/etc" => "alpine-release  group  hostname  hosts  os-release  passwd  resolv.conf  ssl  timezone".into(),
                _ => String::new(),
            },
            "ps" => format!("PID   USER     TIME  COMMAND\n    1 root      0:02 /package/admin/s6/command/s6-svscan -d4 -- /run/service\n  171 abc       4:31 /app/bin/{}\n  402 root      0:00 /bin/bash\n  418 root      0:00 ps", self.name),
            "clear" => "\x1b[H\x1b[2J".into(),
            other => format!("sh: {other}: not found"),
        })
    }
}
