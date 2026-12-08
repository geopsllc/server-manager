//! A believable process list for the mock agent, with moving CPU and I/O.

use anyhow::{Result, bail};
use proto::{Proc, ProcDetail, ProcOverview, ProcSignal, ProcSocket};

pub struct Fake {
    procs: Vec<Proc>,
    tick: u64,
}

fn p(pid: u32, ppid: u32, user: &str, name: &str, cmd: &str, threads: u32, cpu: f32, mem_mib: u64, group: &str, kind: &str) -> Proc {
    Proc {
        pid,
        ppid,
        user: user.into(),
        name: name.into(),
        cmd: cmd.into(),
        state: "S".into(),
        threads,
        nice: 0,
        cpu,
        mem: mem_mib << 20,
        // Most of a program's resident memory is its own; shared libraries are the rest.
        pss: (mem_mib << 20) / 10 * 9,
        read_bps: 0,
        write_bps: 0,
        started: 1000 + pid as u64 * 37,
        start_time: now() - 86400 * 3 + pid as i64 * 11,
        kernel: false,
        group: group.into(),
        // "user-service": a lingering account's own `systemctl --user` service.
        group_kind: if kind == "user-service" { "service".into() } else { kind.into() },
        unit: match kind {
            "service" => format!("/system.slice/{group}.service"),
            "user-service" => format!("/user.slice/user-1001.slice/user@1001.service/app.slice/{group}.service"),
            "container" => format!("/system.slice/docker-{group}.scope"),
            "vm" => format!("/lxc.payload.{group}"),
            "session" => "/user.slice/user-1000.slice/session-4.scope".into(),
            "user" => "/user.slice/user-1002.slice/user@1002.service".into(),
            _ => String::new(),
        },
        owner: String::new(),
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl Fake {
    pub fn new() -> Self {
        let mut procs = vec![
            p(1, 0, "root", "systemd", "/sbin/init splash", 1, 0.0, 14, "", ""),
            p(2, 0, "root", "kthreadd", "", 1, 0.0, 0, "", ""),
            p(312, 1, "root", "systemd-journal", "/usr/lib/systemd/systemd-journald", 1, 0.1, 48, "systemd-journald", "service"),
            p(640, 1, "root", "smbd", "/usr/sbin/smbd --foreground --no-process-group", 1, 0.2, 38, "smbd", "service"),
            p(655, 640, "root", "smbd", "/usr/sbin/smbd --foreground --no-process-group", 1, 1.8, 61, "smbd", "service"),
            p(702, 1, "root", "nfsd", "", 1, 0.0, 0, "", ""),
            p(731, 1, "root", "sshd", "sshd: /usr/sbin/sshd -D [listener] 0 of 10-100 startups", 1, 0.0, 9, "ssh", "service"),
            p(820, 1, "root", "dockerd", "/usr/bin/dockerd -H fd:// --containerd=/run/containerd/containerd.sock", 24, 0.6, 112, "docker", "service"),
            p(845, 1, "root", "containerd", "/usr/bin/containerd", 18, 0.3, 54, "containerd", "service"),
            p(990, 1, "root", "server-manager-agent", "/usr/local/bin/server-manager-agent", 6, 0.2, 18, "server-manager-agent", "service"),
            p(991, 1, "server-manager", "server-manager-web", "/usr/local/bin/server-manager-web", 8, 0.4, 22, "server-manager-web", "service"),
            p(1204, 1, "root", "containerd-shim", "/usr/bin/containerd-shim-runc-v2 -namespace moby -id 3f9a1c", 12, 0.0, 12, "containerd", "service"),
            p(1230, 1204, "root", "node", "node /server/server.js", 22, 14.5, 1840, "scrypted", "container"),
            p(1231, 1230, "root", "ffmpeg", "ffmpeg -hide_banner -i rtsp://camera-1/stream -c copy -f mp4 pipe:", 4, 6.2, 210, "scrypted", "container"),
            p(1232, 1230, "root", "ffmpeg", "ffmpeg -hide_banner -i rtsp://camera-2/stream -c copy -f mp4 pipe:", 4, 5.9, 198, "scrypted", "container"),
            p(1310, 1, "root", "containerd-shim", "/usr/bin/containerd-shim-runc-v2 -namespace moby -id 8b21de", 12, 0.0, 11, "containerd", "service"),
            p(1325, 1310, "root", "python3", "python3 -m uvicorn open_webui.main:app --host 0.0.0.0 --port 8080", 31, 2.1, 920, "open-webui", "container"),
            p(1395, 1, "root", "containerd-shim", "/usr/bin/containerd-shim-runc-v2 -namespace moby -id c07e44", 11, 0.0, 10, "containerd", "service"),
            p(1402, 1395, "root", "watchtower", "/watchtower --schedule 0 0 4 * * *", 9, 0.0, 16, "watchtower", "container"),
            p(1510, 1, "root", "qemu-system-x86", "/opt/incus/bin/qemu-system-x86_64 -S -name web -uuid 6b1d…", 7, 3.4, 2110, "web", "vm"),
            p(2101, 731, "root", "sshd", "sshd: admin [priv]", 1, 0.0, 10, "session 4", "session"),
            p(2110, 2101, "admin", "bash", "-bash", 1, 0.0, 5, "session 4", "session"),
            p(2140, 2110, "admin", "rsync", "rsync -a --info=progress2 /srv/photos/ /mnt/backup/photos/", 1, 9.8, 34, "session 4", "session"),
            p(1700, 1, "postgres", "postgres", "/usr/lib/postgresql/16/bin/postgres -D /var/lib/postgresql/16/main", 1, 0.1, 64, "postgresql@16-main", "service"),
            p(1711, 1700, "postgres", "postgres", "postgres: 16/main: checkpointer", 1, 0.0, 22, "postgresql@16-main", "service"),
            p(1712, 1700, "postgres", "postgres", "postgres: 16/main: background writer", 1, 0.0, 18, "postgresql@16-main", "service"),
            p(1713, 1700, "postgres", "postgres", "postgres: 16/main: walwriter", 1, 0.0, 15, "postgresql@16-main", "service"),
            p(1714, 1700, "postgres", "postgres", "postgres: 16/main: autovacuum launcher", 1, 0.0, 17, "postgresql@16-main", "service"),
            p(1790, 1700, "postgres", "postgres", "postgres: 16/main: immich immich 172.18.0.5(41234) idle", 1, 3.2, 96, "postgresql@16-main", "service"),
            // UniFi OS Server, as on a real box: uosserver.service starts rootless Podman
            // as the uosserver account, whose user manager holds the container.
            p(3000, 1, "uosserver", "uosserver-service", "/usr/local/bin/uosserver-service", 6, 0.0, 22, "uosserver", "service"),
            p(3001, 3000, "uosserver", "discovery", "/usr/local/bin/discovery", 4, 0.0, 9, "uosserver", "service"),
            p(3002, 3000, "uosserver", "podman", "podman start --attach uosserver", 9, 0.0, 30, "uosserver", "user"),
            p(3010, 1, "uosserver", "systemd", "/usr/lib/systemd/systemd --user", 1, 0.0, 10, "uosserver", "user"),
            p(3011, 3010, "uosserver", "(sd-pam)", "(sd-pam)", 1, 0.0, 2, "uosserver", "user"),
            p(3012, 3010, "uosserver", "dbus-daemon", "/usr/bin/dbus-daemon --session --address=systemd:", 1, 0.0, 4, "uosserver", "user"),
            p(3020, 1, "uosserver", "catatonit", "catatonit -P", 1, 0.0, 1, "uosserver", "user"),
            p(3021, 1, "uosserver", "pasta", "/usr/bin/pasta --config-net -t 11443 -u 10001", 2, 0.1, 6, "uosserver", "user"),
            p(3100, 1, "uosserver", "conmon", "/usr/bin/conmon --api-version 1 -c e0e7509de012 -u e0e7509de012 -r /usr/bin/runc -n uosserver", 2, 0.0, 2, "uosserver", "user"),
            p(3110, 3100, "100000", "systemd", "/sbin/init", 1, 0.0, 12, "uosserver", "user"),
            p(3120, 3110, "100999", "unifi-core", "/usr/share/unifi-core/app/service.js", 11, 0.8, 310, "uosserver", "user"),
            p(3130, 3110, "100999", "java", "/usr/bin/java -Xmx1024M -jar /usr/lib/unifi/lib/ace.jar start", 96, 2.4, 1280, "uosserver", "user"),
            p(3140, 3110, "100999", "mongod", "/usr/bin/mongod --dbpath /usr/lib/unifi/data/db --port 27117", 34, 0.6, 410, "uosserver", "user"),
            p(3150, 3110, "100115", "postgres", "/usr/lib/postgresql/14/bin/postgres -D /var/lib/postgresql/14/main", 1, 0.1, 58, "uosserver", "user"),
            p(3151, 3150, "100115", "postgres", "postgres: 14/main: checkpointer", 1, 0.0, 20, "uosserver", "user"),
            p(3152, 3150, "100115", "postgres", "postgres: 14/main: walwriter", 1, 0.0, 14, "uosserver", "user"),
            p(3160, 3110, "100999", "unifi-directory", "/usr/bin/unifi-directory", 8, 0.1, 44, "uosserver", "user"),
            p(3300, 1, "alice", "syncthing", "/usr/bin/syncthing serve --no-browser --logflags=0", 14, 0.3, 64, "syncthing", "user-service"),
            p(3301, 3300, "alice", "syncthing", "/usr/bin/syncthing serve --no-browser --logflags=0", 18, 0.9, 120, "syncthing", "user-service"),
            p(2600, 1, "root", "mdadm", "/sbin/mdadm --monitor --scan", 1, 0.0, 3, "mdmonitor", "service"),
            p(2701, 1, "root", "cron", "/usr/sbin/cron -f -P", 1, 0.0, 3, "cron", "service"),
        ];
        let kernel = [(14, "ksoftirqd/0"), (15, "rcu_preempt"), (41, "kworker/u16:2-events_unbound"), (88, "md0_raid5"), (89, "jbd2/md0-8"), (120, "kswapd0")];
        for (pid, name) in kernel {
            let mut k = p(pid, 2, "root", name, "", 1, 0.0, 0, "", "");
            k.kernel = true;
            k.state = "I".into();
            procs.push(k);
        }
        procs[1].kernel = true;
        procs[5].kernel = true;
        procs[5].ppid = 2;
        // Postgres workers all map the same shared buffers, and smbd's children share
        // most of the parent's pages: resident memory counts those once per process.
        for p in procs.iter_mut() {
            match p.name.as_str() {
                "postgres" if p.pid != 1700 => p.pss = p.mem / 4,
                "smbd" if p.pid != 640 => p.pss = p.mem / 3,
                "ffmpeg" => p.pss = p.mem / 2,
                _ => {}
            }
        }
        procs.sort_by_key(|p| p.pid);
        for p in procs.iter_mut() {
            p.owner = p.unit.clone();
        }
        crate::procs::merge_owners(&mut procs);
        Fake { procs, tick: 0 }
    }

    pub fn overview(&mut self) -> ProcOverview {
        self.tick += 1;
        let t = self.tick as f32;
        let mut out = self.procs.clone();
        for (i, p) in out.iter_mut().enumerate() {
            if p.state == "T" {
                p.cpu = 0.0;
                continue;
            }
            let wave = ((t * 0.7 + i as f32 * 1.3).sin() + 1.0) / 2.0;
            p.cpu = ((p.cpu * (0.6 + 0.8 * wave)) * 10.0).round() / 10.0;
            if p.cpu > 1.0 {
                p.state = if wave > 0.5 { "R".into() } else { "S".into() };
            }
            p.read_bps = match p.name.as_str() {
                "rsync" => (60.0e6 * (0.7 + 0.6 * wave)) as u64,
                "smbd" if p.pid == 655 => (12.0e6 * wave) as u64,
                "md0_raid5" | "jbd2/md0-8" => (2.0e6 * wave) as u64,
                _ => 0,
            };
            p.write_bps = match p.name.as_str() {
                "rsync" => (58.0e6 * (0.7 + 0.6 * wave)) as u64,
                "ffmpeg" => (1.5e6 * (0.5 + wave)) as u64,
                "systemd-journal" => (20.0e3 * wave) as u64,
                "jbd2/md0-8" => (400.0e3 * wave) as u64,
                _ => 0,
            };
        }
        let threads = out.iter().map(|p| p.threads).sum();
        ProcOverview { procs: out, cpus: 8, mem_total: 32 << 30, threads, load: [1.42, 1.18, 0.97] }
    }

    fn find(&mut self, pid: u32) -> Result<&mut Proc> {
        match self.procs.iter_mut().find(|p| p.pid == pid) {
            Some(p) => Ok(p),
            None => bail!("PID {pid} has already exited"),
        }
    }

    pub fn detail(&mut self, pid: u32, with: &[u32]) -> Result<ProcDetail> {
        let children = self.procs.iter().filter(|c| c.ppid == pid).count() as u32;
        let p = self.overview().procs.into_iter().find(|p| p.pid == pid);
        let Some(p) = p else { bail!("that process has exited") };
        let exe = p.cmd.split_whitespace().next().filter(|e| e.starts_with('/')).unwrap_or("").to_string();
        let mut files = vec!["/var/log/syslog".to_string()];
        let mut sockets = vec![];
        match p.name.as_str() {
            "smbd" => {
                files = vec!["/srv/media/Movies/Dune (2021).mkv".into(), "/var/lib/samba/private/secrets.tdb".into(), "/var/log/samba/log.smbd".into()];
                sockets.push(ProcSocket { proto: "tcp".into(), local: "0.0.0.0:445".into(), remote: "0.0.0.0:0".into(), state: "LISTEN".into(), ..Default::default() });
                sockets.push(ProcSocket { proto: "tcp".into(), local: "192.168.1.10:445".into(), remote: "192.168.1.42:51022".into(), state: "ESTABLISHED".into(), ..Default::default() });
            }
            "node" => {
                files = vec!["/server/volume/scrypted.db".into(), "/server/volume/plugins/@scrypted/nvr/recordings/index.json".into()];
                sockets.push(ProcSocket { proto: "tcp46".into(), local: "*:10443".into(), remote: "[::]:0".into(), state: "LISTEN".into(), ..Default::default() });
                sockets.push(ProcSocket { proto: "tcp".into(), local: "192.168.1.10:10443".into(), remote: "192.168.1.42:50211".into(), state: "ESTABLISHED".into(), ..Default::default() });
                sockets.push(ProcSocket { proto: "udp".into(), local: "0.0.0.0:5353".into(), remote: "0.0.0.0:0".into(), state: "OPEN".into(), ..Default::default() });
            }
            "rsync" => files = vec!["/srv/photos/2024/IMG_2231.HEIC".into(), "/mnt/backup/photos/2024/.IMG_2231.HEIC.Xa82Lq".into()],
            "sshd" => {
                sockets.push(ProcSocket { proto: "tcp".into(), local: "0.0.0.0:22".into(), remote: "0.0.0.0:0".into(), state: "LISTEN".into(), ..Default::default() });
                sockets.push(ProcSocket { proto: "tcp6".into(), local: "[::]:22".into(), remote: "[::]:0".into(), state: "LISTEN".into(), ..Default::default() });
            }
            _ => {}
        }
        // Sockets held by the program's other processes, like a container's
        // nginx under its entrypoint script.
        for w in with {
            let Some(o) = self.procs.iter().find(|x| x.pid == *w) else { continue };
            if o.name == "nginx" || o.name == "java" {
                let port = if o.name == "nginx" { "3000" } else { "8443" };
                sockets.push(ProcSocket { proto: "tcp46".into(), local: format!("*:{port}"), remote: "[::]:0".into(), state: "LISTEN".into(), pid: o.pid, name: o.name.clone() });
            }
        }
        for s in &mut sockets {
            if s.pid == 0 {
                s.pid = p.pid;
                s.name = p.name.clone();
            }
        }
        let cgroup = match p.group_kind.as_str() {
            "service" => format!("/system.slice/{}.service", p.group),
            "container" => "/system.slice/docker-3f9a1c0d2e4b5a6978c8d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2.scope".into(),
            "vm" => format!("/lxc.payload.{}", p.group),
            "session" => "/user.slice/user-1000.slice/session-4.scope".into(),
            _ => "/init.scope".into(),
        };
        Ok(ProcDetail {
            cmdline: p.cmd.split_whitespace().map(str::to_string).collect(),
            exe,
            cwd: "/".into(),
            cgroup,
            virt: p.mem * 4,
            swap: 0,
            read_total: p.read_bps * 3600,
            write_total: p.write_bps * 3600 + (5 << 20),
            fd_count: files.len() as u32 + sockets.len() as u32 + 3,
            other_fds: 3,
            files,
            sockets,
            children,
            proc: p,
        })
    }

    pub fn signal(&mut self, pid: u32, sig: ProcSignal) -> Result<String> {
        if pid <= 2 {
            bail!("PID {pid} is part of the kernel / init and can't be signalled here");
        }
        if self.find(pid)?.kernel {
            bail!("kernel threads can't be signalled");
        }
        match sig {
            ProcSignal::Term | ProcSignal::Kill | ProcSignal::Int => {
                // Children go with it, like a service's helpers would.
                let mut gone = vec![pid];
                while let Some(c) = self.procs.iter().find(|p| !gone.contains(&p.pid) && gone.contains(&p.ppid)).map(|p| p.pid) {
                    gone.push(c);
                }
                self.procs.retain(|p| !gone.contains(&p.pid));
                Ok(format!("PID {pid} exited"))
            }
            ProcSignal::Stop => {
                self.find(pid)?.state = "T".into();
                Ok(format!("Paused PID {pid} (SIGSTOP)"))
            }
            ProcSignal::Cont => {
                self.find(pid)?.state = "S".into();
                Ok(format!("Resumed PID {pid} (SIGCONT)"))
            }
            ProcSignal::Hup => Ok(format!("Sent SIGHUP to PID {pid}")),
        }
    }

    pub fn signal_tree(&mut self, pid: u32, sig: ProcSignal) -> Result<String> {
        let mut tree = vec![pid];
        while let Some(c) = self.procs.iter().find(|p| !tree.contains(&p.pid) && tree.contains(&p.ppid)).map(|p| p.pid) {
            tree.push(c);
        }
        if tree.iter().any(|p| self.procs.iter().any(|x| x.pid == *p && x.name == "server-manager-agent")) {
            bail!("the Server Manager agent runs under this process; restart it from Services instead");
        }
        let n = tree.len() - 1;
        let msg = self.signal(pid, sig)?;
        if matches!(sig, ProcSignal::Stop | ProcSignal::Cont) {
            let st = if sig == ProcSignal::Stop { "T" } else { "S" };
            for p in self.procs.iter_mut().filter(|p| tree.contains(&p.pid)) {
                p.state = st.into();
            }
        }
        Ok(if n == 0 { msg } else { format!("{msg}, with {n} child process{}", if n == 1 { "" } else { "es" }) })
    }

    pub fn signal_units(&mut self, units: &[String], sig: ProcSignal) -> Result<String> {
        let inside = |p: &Proc| units.contains(&p.unit);
        let pids: Vec<u32> = self.procs.iter().filter(|p| inside(p)).map(|p| p.pid).collect();
        if pids.is_empty() {
            bail!("it has no processes left");
        }
        if self.procs.iter().any(|p| inside(p) && p.name == "server-manager-agent") {
            bail!("the Server Manager agent runs there; restart it from Services instead");
        }
        let n = pids.len();
        match sig {
            ProcSignal::Term | ProcSignal::Kill | ProcSignal::Int => self.procs.retain(|p| !units.contains(&p.unit)),
            ProcSignal::Stop | ProcSignal::Cont => {
                let st = if sig == ProcSignal::Stop { "T" } else { "S" };
                for p in self.procs.iter_mut().filter(|p| units.contains(&p.unit)) {
                    p.state = st.into();
                }
            }
            ProcSignal::Hup => {}
        }
        Ok(format!("Sent {sig:?} to {n} process{}", if n == 1 { "" } else { "es" }))
    }

    pub fn renice(&mut self, pid: u32, nice: i32) -> Result<String> {
        if pid <= 2 {
            bail!("PID {pid} is part of the kernel / init and can't be changed here");
        }
        self.find(pid)?.nice = nice;
        Ok(format!("PID {pid} now runs at nice {nice}"))
    }
}
