//! server-manager-agent: the only process that runs as root.
//!
//! It listens on a Unix socket that only the web service user can reach,
//! accepts the typed requests defined in `server-manager-proto`, and performs
//! them with D-Bus calls or fixed-argv commands. It owns the session table, so
//! every privileged request is tied to a real PAM login.

mod accounts;
mod ark;
mod auth;
mod copy;
mod disks;
mod docker;
mod exports;
mod fail2ban;
mod files;
mod fstab;
mod gateway;
mod iceroot;
mod mainsail;
mod incus;
mod joblog;
mod journal;
mod mdstat;
mod mock;
mod mock_docker;
mod mock_files;
mod mock_iceroot;
mod mock_mainsail;
mod mock_ark;
mod mock_incus;
mod mock_procs;
mod mounts;
mod procs;
mod podman;
mod pty;
mod raidops;
mod security;
mod wireguard;
#[cfg(target_os = "linux")]
mod pam;
mod sessions;
mod shares;
mod smbconf;
mod selfupdate;
mod software;
mod systemd;
mod users;
mod zip;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Parser;
use proto::framing::{self, Conn};
use proto::{ErrorCode, MdArray, RaidAction, Request, Response, ShareFile, UiLayout, VmAction, VmSnapshotOp, VmTerm};
use tokio::net::{UnixListener, UnixStream};
use tracing::{info, warn};

use crate::sessions::{Sessions, Need};

#[derive(Parser, Debug)]
#[command(version, about)]
struct Args {
    /// Socket path to listen on.
    #[arg(long, env = "SM_AGENT_SOCKET", default_value = proto::DEFAULT_AGENT_SOCKET)]
    socket: String,
    /// System user the web process runs as; only it (and root) may connect.
    #[arg(long, env = "SM_WEB_USER", default_value = "server-manager")]
    web_user: String,
    /// Persistent state (SMART history). systemd sets STATE_DIRECTORY from StateDirectory=.
    #[arg(long, env = "STATE_DIRECTORY", default_value = "/var/lib/server-manager")]
    state_dir: std::path::PathBuf,
    /// Development mode: fake data, any non-empty password logs in, no root needed.
    #[arg(long)]
    mock: bool,
}

pub struct Agent {
    pub sessions: Sessions,
    pub disks: disks::Monitor,
    pub mock: bool,
    shares: shares::Store,
    allowed_uids: Vec<u32>,
    /// Mock mode: scrubs "running" per array (action, started).
    mock_scrubs: std::sync::Mutex<std::collections::HashMap<String, (RaidAction, std::time::Instant)>>,
    /// Mock mode: arrays whose members can be failed, removed and added.
    mock_raid: std::sync::Mutex<mock::RaidState>,
    /// Docker engine (the real socket, or a fake one in mock mode); 'static so
    /// background jobs (install, Watchtower run) can use it.
    docker: &'static docker::Engine,
    docker_state: &'static docker::State,
    podman: &'static podman::Podman,
    /// apt state and the background job; 'static for the same reason.
    software: &'static software::State,
    selfupdate: &'static selfupdate::State,
    users: users::State,
    incus: &'static incus::State,
    procs: procs::State,
    iceroot: &'static iceroot::State,
    mainsail: &'static mainsail::State,
    ark: &'static ark::State,
    files: &'static files::State,
    security: security::State,
    fail2ban: &'static fail2ban::State,
    wireguard: &'static wireguard::State,
    /// Where the sidebar layout for this server is kept.
    ui_layout: std::path::PathBuf,
}

fn main() -> Result<()> {
    // A background job's terminal (joblog.rs): this process then only runs that command.
    let mut argv = std::env::args_os();
    if argv.nth(1).is_some_and(|a| a == joblog::ARG) {
        std::process::exit(joblog::main(argv));
    }
    run()
}

#[tokio::main]
async fn run() -> Result<()> {
    // Under systemd the journal adds the time, and colour codes would end up in it.
    let journal = std::env::var_os("JOURNAL_STREAM").is_some();
    let log = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(!journal);
    if journal { log.without_time().init() } else { log.init() }
    let args = Args::parse();

    let mut allowed_uids = vec![0];
    let mut socket_gid = None;
    if args.mock {
        // Mock mode accepts any password and skips the socket's uid check: never as root.
        if unsafe { libc::geteuid() } == 0 {
            anyhow::bail!("--mock is for development and refuses to run as root");
        }
        warn!("MOCK MODE: fake data, any non-empty password is accepted. Never use in production.");
    } else {
        let web = accounts::lookup_user(&args.web_user)
            .with_context(|| format!("web user '{}' not found", args.web_user))?;
        allowed_uids.push(web.uid);
        socket_gid = Some(web.gid);
    }

    if let Some(dir) = std::path::Path::new(&args.socket).parent() {
        std::fs::create_dir_all(dir).ok();
    }
    let _ = std::fs::remove_file(&args.socket);
    let listener = UnixListener::bind(&args.socket).with_context(|| format!("bind {}", args.socket))?;
    std::fs::set_permissions(&args.socket, std::fs::Permissions::from_mode(0o660))?;
    if let Some(gid) = socket_gid {
        // Only root and the web service's group may reach the socket (dir 0750, socket 0660).
        if let Some(dir) = std::path::Path::new(&args.socket).parent() {
            std::os::unix::fs::chown(dir, None, Some(gid))?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o750))?;
        }
        std::os::unix::fs::chown(&args.socket, None, Some(gid))?;
    }
    info!(socket = %args.socket, "agent listening");

    let state_dir = if args.mock {
        None
    } else {
        std::fs::create_dir_all(&args.state_dir).ok();
        let _ = raidops::KLOG_FILE.set(args.state_dir.join("kernel-disk-events.json"));
        Some(args.state_dir.as_path())
    };
    let agent = Arc::new(Agent {
        sessions: Sessions::new(),
        disks: disks::Monitor::new(args.mock, state_dir),
        mock: args.mock,
        shares: shares::Store::new(args.mock, state_dir),
        allowed_uids,
        mock_scrubs: Default::default(),
        mock_raid: std::sync::Mutex::new(mock::RaidState::new()),
        podman: Box::leak(Box::new(podman::Podman::new(args.mock))),
        docker: Box::leak(Box::new(if args.mock { docker::Engine::Mock(std::sync::Mutex::new(mock_docker::Fake::new())) } else { docker::Engine::Real(docker::SOCKET.into()) })),
        docker_state: Box::leak(Box::default()),
        software: Box::leak(Box::new(software::State::new(args.mock, state_dir))),
        selfupdate: Box::leak(Box::new(selfupdate::State::new(args.mock))),
        users: users::State::new(args.mock),
        incus: Box::leak(Box::new(incus::State::new(args.mock, state_dir))),
        procs: procs::State::new(args.mock),
        iceroot: Box::leak(Box::new(iceroot::State::new(args.mock, state_dir))),
        mainsail: Box::leak(Box::new(mainsail::State::new(args.mock, state_dir))),
        ark: Box::leak(Box::new(ark::State::new(args.mock, state_dir))),
        files: Box::leak(Box::new(files::State::new(args.mock, state_dir))),
        security: security::State::new(),
        fail2ban: Box::leak(Box::new(fail2ban::State::new(args.mock, state_dir))),
        wireguard: Box::leak(Box::new(wireguard::State::new(args.mock))),
        ui_layout: match state_dir {
            Some(d) => d.join("ui-layout.json"),
            None => std::env::temp_dir().join("server-manager-mock-ui-layout.json"),
        },
    });
    // An update that was running when the agent last stopped keeps going in its own unit.
    if let Some(dir) = state_dir {
        let _ = agent.docker_state.run_log.set(dir.join("watchtower-runs.log"));
    }
    software::adopt(agent.software).await;

    // SMART refresh in the background, so page loads never wait on smartctl.
    let monitor = agent.clone();
    tokio::spawn(async move {
        loop {
            if let Err(e) = monitor.disks.refresh().await {
                warn!("disk refresh failed: {e:#}");
            }
            tokio::time::sleep(disks::REFRESH_EVERY).await;
        }
    });

    // Log searches that can take minutes on a big journal also run in the background,
    // at low priority, so pages only read their results.
    if !args.mock {
        let logs = agent.clone();
        tokio::spawn(async move { security::run(&logs.security).await });
        tokio::spawn(async move {
            loop {
                raidops::refresh_kernel_log().await;
                tokio::time::sleep(raidops::KLOG_REFRESH).await;
            }
        });
    }

    let reaper = agent.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            reaper.sessions.reap();
        }
    });

    loop {
        let (stream, _) = listener.accept().await?;
        let agent = agent.clone();
        tokio::spawn(async move {
            if let Err(e) = serve(agent, stream).await {
                warn!("connection error: {e:#}");
            }
        });
    }
}

/// The container engine a request names: Docker ("") or one of the Podmans.
async fn engine_of(agent: &Agent, id: &str) -> Result<&'static docker::Engine, Response> {
    if !proto::validate::engine_id(id) {
        return Err(err(ErrorCode::Invalid, "invalid container engine"));
    }
    if id.is_empty() {
        return Ok(agent.docker);
    }
    agent.podman.engine(id).await.map_err(|e| err(ErrorCode::Invalid, format!("{e:#}")))
}

/// Docker's state for Docker; Podman's own for a Podman.
fn engine_state(agent: &Agent, id: &str) -> &'static docker::State {
    if id.is_empty() { agent.docker_state } else { &agent.podman.state }
}

async fn exec_attach(agent: &Agent, session: &str, id: &str, cols: u16, rows: u16, engine: &str) -> Result<(docker::Shell, &'static docker::Engine), Response> {
    // A root shell in a container: same re-auth as other powerful actions.
    let s = agent.sessions.check(session, Need::Elevated)?;
    if !proto::validate::container_ref(id) {
        return Err(err(ErrorCode::Invalid, "invalid container"));
    }
    let e = engine_of(agent, engine).await?;
    info!(user = %s.username, %id, %engine, "container terminal opened");
    let sh = docker::exec_open(e, id, cols.clamp(10, 500), rows.clamp(5, 300)).await.map_err(|e| err(ErrorCode::Invalid, format!("{e:#}")))?;
    Ok((sh, e))
}

/// Pump bytes between the web side (raw frames) and the shell until either ends.
async fn terminal(engine: &docker::Engine, mut conn: Conn<UnixStream>, shell: docker::Shell) -> Result<()> {
    use framing::{EXEC_DATA, EXEC_EXIT, EXEC_RESIZE};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let size = |d: &[u8]| (d.len() == 4).then(|| (u16::from_be_bytes([d[0], d[1]]), u16::from_be_bytes([d[2], d[3]])));
    match shell {
        docker::Shell::Real { io, exec } => {
            let (mut rd, mut wr) = io.into_split();
            let mut buf = vec![0u8; 16384];
            loop {
                tokio::select! {
                    n = rd.read(&mut buf) => {
                        let n = n?;
                        if n == 0 { break; }
                        framing::send_raw(&mut conn, EXEC_DATA, &buf[..n]).await?;
                    }
                    f = framing::recv_raw(&mut conn) => match f? {
                        // The browser went away: dropping the stream hangs up the shell.
                        None => return Ok(()),
                        Some((EXEC_DATA, d)) => wr.write_all(&d).await?,
                        Some((EXEC_RESIZE, d)) => if let Some((c, r)) = size(&d) { docker::exec_resize(engine, &exec, c, r).await },
                        Some(_) => {}
                    }
                }
            }
            let code = docker::exec_exit(engine, &exec).await.map(|c| c.to_string()).unwrap_or_default();
            framing::send_raw(&mut conn, EXEC_EXIT, code.as_bytes()).await?;
        }
        docker::Shell::Mock(mut sh) => {
            framing::send_raw(&mut conn, EXEC_DATA, &sh.banner()).await?;
            while let Some((tag, d)) = framing::recv_raw(&mut conn).await? {
                if tag != EXEC_DATA {
                    continue;
                }
                let (out, exit) = sh.input(&d);
                framing::send_raw(&mut conn, EXEC_DATA, &out).await?;
                if let Some(code) = exit {
                    framing::send_raw(&mut conn, EXEC_EXIT, code.to_string().as_bytes()).await?;
                    break;
                }
            }
        }
    }
    Ok(())
}

/// The output of a background job, for whoever may see the page it's on.
fn job_output(agent: &Agent, session: &str, kind: &str, user: &str, network: &str) -> Result<joblog::Source, Response> {
    let unknown = || err(ErrorCode::Invalid, "no such job");
    if kind == "software" {
        agent.sessions.check(session, Need::Viewer)?;
        return Ok(software::output_source(agent.software));
    }
    agent.sessions.check(session, Need::Admin)?;
    match kind {
        "iceroot" => iceroot::output_source(agent.iceroot, user, network),
        "mainsail" => mainsail::output_source(agent.mainsail, user),
        "ark" => ark::output_source(agent.ark, user),
        _ => None,
    }
    .ok_or_else(unknown)
}

async fn vm_attach(agent: &Agent, session: &str, name: &str, kind: VmTerm, cols: u16, rows: u16) -> Result<incus::Term, Response> {
    let s = agent.sessions.check(session, Need::Elevated)?;
    info!(user = %s.username, %name, ?kind, "VM terminal opened");
    incus::attach(agent.incus, name, kind, cols.clamp(10, 500), rows.clamp(5, 300)).await.map_err(|e| err(ErrorCode::Invalid, format!("{e:#}")))
}

/// Pump a VM shell / console: Incus's data websocket carries the bytes, its control one the resizes.
async fn vm_terminal(mut conn: Conn<UnixStream>, term: incus::Term, kind: VmTerm) -> Result<()> {
    use framing::{EXEC_DATA, EXEC_EXIT, EXEC_RESIZE};
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let size = |d: &[u8]| (d.len() == 4).then(|| (u16::from_be_bytes([d[0], d[1]]), u16::from_be_bytes([d[2], d[3]])));
    match term {
        incus::Term::Real { mut data, mut control, op } => {
            loop {
                tokio::select! {
                    m = data.next() => match m {
                        Some(Ok(Message::Binary(b))) => framing::send_raw(&mut conn, EXEC_DATA, &b).await?,
                        Some(Ok(Message::Text(t))) => framing::send_raw(&mut conn, EXEC_DATA, t.as_bytes()).await?,
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                        Some(Ok(_)) => {}
                    },
                    // Incus may ping or close the control socket; nothing to read from it otherwise.
                    m = control.next() => if matches!(m, None | Some(Err(_)) | Some(Ok(Message::Close(_)))) { break },
                    f = framing::recv_raw(&mut conn) => match f? {
                        None => {
                            let _ = data.close(None).await;
                            let _ = control.close(None).await;
                            return Ok(());
                        }
                        Some((EXEC_DATA, d)) => data.send(Message::Binary(d.into())).await?,
                        Some((EXEC_RESIZE, d)) => if let Some((c, r)) = size(&d) {
                            control.send(Message::Text(incus::resize_msg(c, r).into())).await?;
                        },
                        Some(_) => {}
                    }
                }
            }
            let code = if kind == VmTerm::Shell { incus::exit_code(&op).await.map(|c| c.to_string()).unwrap_or_default() } else { String::new() };
            framing::send_raw(&mut conn, EXEC_EXIT, code.as_bytes()).await?;
        }
        incus::Term::Mock(mut sh) => {
            framing::send_raw(&mut conn, EXEC_DATA, &sh.banner()).await?;
            while let Some((tag, d)) = framing::recv_raw(&mut conn).await? {
                if tag != EXEC_DATA {
                    continue;
                }
                let (out, exit) = sh.input(&d);
                framing::send_raw(&mut conn, EXEC_DATA, &out).await?;
                if let Some(code) = exit {
                    framing::send_raw(&mut conn, EXEC_EXIT, code.to_string().as_bytes()).await?;
                    break;
                }
            }
        }
    }
    Ok(())
}

async fn host_shell(agent: &Agent, session: &str, cols: u16, rows: u16) -> Result<(pty::Pty, pty::Io), Response> {
    // A shell on the host as yourself (sudo works as usual): same re-auth as other powerful actions.
    let s = agent.sessions.check(session, Need::Elevated)?;
    if !agent.mock && accounts::lookup_user(&s.username).is_none() {
        return Err(err(ErrorCode::Invalid, "only local accounts (in /etc/passwd) can open a terminal"));
    }
    info!(user = %s.username, "host terminal opened");
    pty::spawn(pty::login_command(&s.username, agent.mock), cols.clamp(10, 500), rows.clamp(5, 300)).map_err(|e| err(ErrorCode::Internal, format!("{e:#}")))
}

/// Pump the host shell. The PTY itself is served by its own threads (see pty.rs);
/// this only moves bytes, so nothing here can hold up the rest of the agent.
async fn host_terminal(mut conn: Conn<UnixStream>, pty: pty::Pty, io: pty::Io) -> Result<()> {
    use framing::{EXEC_DATA, EXEC_EXIT, EXEC_RESIZE};
    let pty::Io { mut output, input } = io;
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    // Input the PTY isn't taking yet. Output keeps flowing meanwhile; reading from
    // the browser pauses only once a lot is waiting.
    let mut pending: std::collections::VecDeque<Vec<u8>> = Default::default();
    let mut queued = 0usize;
    loop {
        tokio::select! {
            d = output.recv() => match d {
                Some(d) => framing::send_raw(&mut conn, EXEC_DATA, &d).await?,
                None => break,
            },
            p = input.reserve(), if !pending.is_empty() => match p {
                Ok(p) => {
                    let d = pending.pop_front().unwrap_or_default();
                    queued -= d.len();
                    p.send(d);
                }
                Err(_) => break,
            },
            f = framing::recv_raw(&mut conn), if queued < 1 << 20 => match f? {
                // The browser went away: dropping the PTY hangs up the session.
                None => return Ok(()),
                Some((EXEC_DATA, d)) => {
                    queued += d.len();
                    pending.push_back(d);
                }
                Some((EXEC_RESIZE, d)) => if d.len() == 4 {
                    pty.resize(u16::from_be_bytes([d[0], d[1]]), u16::from_be_bytes([d[2], d[3]]));
                },
                Some(_) => {}
            },
            _ = tick.tick() => if pty.exited() {
                // Pass on the last output (the shell's goodbye) before ending.
                while let Ok(Some(d)) = tokio::time::timeout(std::time::Duration::from_millis(150), output.recv()).await {
                    framing::send_raw(&mut conn, EXEC_DATA, &d).await?;
                }
                break;
            },
        }
    }
    pty.exited();
    framing::send_raw(&mut conn, EXEC_EXIT, pty.exit_code().as_bytes()).await
}

type Reader = Box<dyn tokio::io::AsyncRead + Unpin + Send>;

/// Open a download of one file, from `offset`.
async fn read_open(agent: &Agent, session: &str, path: &str, offset: u64) -> Result<(Response, Reader), Response> {
    use tokio::io::AsyncSeekExt;
    let s = agent.sessions.check(session, fs_need(&[], &[path.to_string()], false))?;
    let bad = |e: anyhow::Error| err(ErrorCode::Invalid, format!("{e:#}"));
    let v = files::clean(path).map_err(bad)?;
    let real = agent.files.real(&v).map_err(bad)?;
    let m = tokio::fs::metadata(&real).await.map_err(|e| bad(anyhow::anyhow!("{v}: {e}")))?;
    let name = real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "root".into());
    let mtime = std::os::unix::fs::MetadataExt::mtime(&m);
    if offset == 0 {
        info!(user = %s.username, path = %v, "download");
    }
    if m.is_dir() {
        return Err(bad(anyhow::anyhow!("{v} is a folder; folders are copied file by file")));
    }
    let mut f = tokio::fs::File::open(&real).await.map_err(|e| bad(anyhow::anyhow!("{v}: {e}")))?;
    if offset > 0 {
        f.seek(std::io::SeekFrom::Start(offset)).await.map_err(|e| bad(e.into()))?;
    }
    Ok((Response::FsStream { name, size: m.len(), mtime }, Box::new(f)))
}

/// Plan a zip of `paths` (all from one folder); names inside are relative to that folder.
async fn zip_open(agent: &Agent, session: &str, paths: &[String]) -> Result<(Response, zip::Plan), Response> {
    let s = agent.sessions.check(session, fs_need(&[], paths, true))?;
    let bad = |e: anyhow::Error| err(ErrorCode::Invalid, format!("{e:#}"));
    if paths.is_empty() {
        return Err(bad(anyhow::anyhow!("nothing to download")));
    }
    let mut items = vec![];
    for p in paths {
        let v = files::clean(p).map_err(bad)?;
        let name = v.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("root").to_string();
        items.push((agent.files.real(&v).map_err(bad)?, name));
    }
    let first = files::clean(&paths[0]).map_err(bad)?;
    let zip_name = if paths.len() == 1 {
        format!("{}.zip", items[0].1)
    } else {
        let parent = first.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        format!("{}.zip", parent.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("Download"))
    };
    info!(user = %s.username, ?paths, "download as zip");
    let plan = tokio::task::spawn_blocking(move || zip::plan(&items)).await.map_err(|e| bad(e.into()))?.map_err(bad)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    Ok((Response::FsStream { name: zip_name, size: plan.total, mtime: now }, plan))
}

/// The zip is written on a blocking thread and handed over in chunks.
async fn zip_out(mut conn: Conn<UnixStream>, plan: zip::Plan) -> Result<()> {
    use proto::framing::{STREAM_DATA, STREAM_END};
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
    let writer = tokio::task::spawn_blocking(move || zip::write(&plan, |b| tx.blocking_send(b.to_vec()).is_ok()));
    while let Some(chunk) = rx.recv().await {
        // A cancelled download drops the receiver, which stops the writer.
        framing::send_raw(&mut conn, STREAM_DATA, &chunk).await?;
    }
    writer.await?;
    framing::send_raw(&mut conn, STREAM_END, &[]).await
}

/// Admin for plain data; Elevated (a fresh password) to write system folders or
/// dot-files, or to read secrets. `read` paths are folders when `recursive`.
fn fs_need(write: &[String], read: &[String], recursive: bool) -> Need {
    let w = write.iter().filter_map(|p| files::clean(p).ok()).any(|v| files::write_sensitive(&v));
    let r = read.iter().filter_map(|p| files::clean(p).ok()).any(|v| files::read_sensitive(&v, recursive));
    if w || r { Need::Elevated } else { Need::Admin }
}

fn child(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

async fn stream_out(mut conn: Conn<UnixStream>, mut r: Reader) -> Result<()> {
    use proto::framing::{STREAM_DATA, STREAM_END, STREAM_ERROR};
    use tokio::io::AsyncReadExt;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        match r.read(&mut buf).await {
            Ok(0) => return framing::send_raw(&mut conn, STREAM_END, &[]).await,
            Ok(n) => framing::send_raw(&mut conn, STREAM_DATA, &buf[..n]).await?,
            Err(e) => return framing::send_raw(&mut conn, STREAM_ERROR, e.to_string().as_bytes()).await,
        }
    }
}

/// Open an upload's partial file, continuing at `offset`.
async fn write_open(agent: &Agent, session: &str, dir: &str, name: &str, offset: u64, replace: bool) -> Result<(tokio::fs::File, std::path::PathBuf, std::path::PathBuf), Response> {
    use tokio::io::AsyncSeekExt;
    let s = agent.sessions.check(session, fs_need(&[child(dir, name)], &[], false))?;
    let bad = |e: anyhow::Error| err(ErrorCode::Invalid, format!("{e:#}"));
    let (part, fin) = agent.files.upload_target(dir, name, offset, replace).map_err(bad)?;
    // O_NOFOLLOW: a symlink planted in a share must not redirect this root-owned write.
    let mut f = tokio::fs::OpenOptions::new().write(true).create(true).truncate(offset == 0).custom_flags(libc::O_NOFOLLOW).open(&part).await.map_err(|e| bad(anyhow::anyhow!("couldn't write in {dir}: {e}")))?;
    f.seek(std::io::SeekFrom::Start(offset)).await.map_err(|e| bad(e.into()))?;
    if offset == 0 {
        info!(user = %s.username, %dir, %name, "upload");
    }
    Ok((f, part, fin))
}

async fn stream_in(agent: &Agent, mut conn: Conn<UnixStream>, mut f: tokio::fs::File, part: std::path::PathBuf, fin: std::path::PathBuf) -> Result<()> {
    use proto::framing::{STREAM_DATA, STREAM_END};
    use tokio::io::AsyncWriteExt;
    loop {
        match framing::recv_raw(&mut conn).await? {
            Some((STREAM_DATA, d)) => f.write_all(&d).await?,
            Some((STREAM_END, _)) => break,
            // Broken off: the partial file stays for a resume.
            _ => return f.flush().await.map_err(Into::into),
        }
    }
    f.flush().await?;
    f.sync_data().await?;
    drop(f);
    let name = fin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let r = agent.files.finish_upload(&part, &fin).map(|_| format!("Uploaded {name}"));
    framing::send(&mut conn, &done(r)).await
}

async fn serve(agent: Arc<Agent>, stream: UnixStream) -> Result<()> {
    let cred = stream.peer_cred()?;
    if !agent.mock && !agent.allowed_uids.contains(&cred.uid()) {
        warn!(uid = cred.uid(), "rejected connection from unauthorized uid");
        return Ok(());
    }
    let mut conn: Conn<UnixStream> = framing::framed(stream);
    while let Some(req) = framing::recv::<_, Request>(&mut conn).await? {
        // A terminal takes the connection over: Ok, then raw frames until it ends.
        if let Request::ExecAttach { session, id, cols, rows, engine } = &req {
            match exec_attach(&agent, session, id, *cols, *rows, engine).await {
                Ok((shell, e)) => {
                    framing::send(&mut conn, &Response::Ok).await?;
                    return terminal(e, conn, shell).await;
                }
                Err(resp) => {
                    framing::send(&mut conn, &resp).await?;
                    continue;
                }
            }
        }
        if let Request::VmAttach { session, name, kind, cols, rows } = &req {
            match vm_attach(&agent, session, name, *kind, *cols, *rows).await {
                Ok(term) => {
                    framing::send(&mut conn, &Response::Ok).await?;
                    return vm_terminal(conn, term, *kind).await;
                }
                Err(resp) => {
                    framing::send(&mut conn, &resp).await?;
                    continue;
                }
            }
        }
        if let Request::HostShell { session, cols, rows } = &req {
            match host_shell(&agent, session, *cols, *rows).await {
                Ok((pty, io)) => {
                    framing::send(&mut conn, &Response::Ok).await?;
                    return host_terminal(conn, pty, io).await;
                }
                Err(resp) => {
                    framing::send(&mut conn, &resp).await?;
                    continue;
                }
            }
        }
        if let Request::JobOutput { session, kind, user, network } = &req {
            match job_output(&agent, session, kind, user, network) {
                Ok(src) => {
                    framing::send(&mut conn, &Response::Ok).await?;
                    return joblog::follow(conn, src).await;
                }
                Err(resp) => {
                    framing::send(&mut conn, &resp).await?;
                    continue;
                }
            }
        }
        if let Request::FsRead { session, path, offset } = &req {
            match read_open(&agent, session, path, *offset).await {
                Ok((head, reader)) => {
                    framing::send(&mut conn, &head).await?;
                    return stream_out(conn, reader).await;
                }
                Err(resp) => {
                    framing::send(&mut conn, &resp).await?;
                    continue;
                }
            }
        }
        if let Request::FsZip { session, paths } = &req {
            match zip_open(&agent, session, paths).await {
                Ok((head, plan)) => {
                    framing::send(&mut conn, &head).await?;
                    return zip_out(conn, plan).await;
                }
                Err(resp) => {
                    framing::send(&mut conn, &resp).await?;
                    continue;
                }
            }
        }
        if let Request::FsWrite { session, dir, name, offset, replace } = &req {
            match write_open(&agent, session, dir, name, *offset, *replace).await {
                Ok((file, part, fin)) => {
                    framing::send(&mut conn, &Response::Ok).await?;
                    return stream_in(&agent, conn, file, part, fin).await;
                }
                Err(resp) => {
                    framing::send(&mut conn, &resp).await?;
                    continue;
                }
            }
        }
        let resp = match handle(&agent, req).await {
            Ok(r) => r,
            Err(e) => {
                warn!("request failed: {e:#}");
                err(ErrorCode::Internal, format!("{e:#}"))
            }
        };
        framing::send(&mut conn, &resp).await?;
    }
    Ok(())
}

pub fn err(code: ErrorCode, message: impl Into<String>) -> Response {
    Response::Error { code, message: message.into() }
}

/// Bail out of a handler with an error response unless the session qualifies.
macro_rules! require {
    ($agent:expr, $session:expr, $need:expr) => {
        match $agent.sessions.check($session, $need) {
            Ok(s) => s,
            Err(resp) => return Ok(resp),
        }
    };
}

async fn handle(agent: &Agent, req: Request) -> Result<Response> {
    match req {
        Request::Login { username, password, remote_addr } => {
            Ok(auth::login(agent, username, password, remote_addr).await)
        }
        Request::Reauth { session, password } => Ok(auth::reauth(agent, &session, password).await),
        Request::Session { session } => {
            let s = require!(agent, &session, Need::Viewer);
            Ok(Response::Session(s))
        }
        Request::Logout { session } => {
            agent.sessions.remove(&session);
            Ok(Response::Ok)
        }

        Request::ListUnits { session } => {
            require!(agent, &session, Need::Viewer);
            let mut units = if agent.mock { mock::units() } else { systemd::list_units().await? };
            // Explain failures (only a handful of units, so a journal read each is fine).
            for u in units.iter_mut().filter(|u| u.active_state == "failed").take(20) {
                let lines = if agent.mock {
                    mock::journal(Some(&u.name), 50)
                } else {
                    journal::tail(Some(&u.name), 50).await.unwrap_or_default()
                };
                u.failure = journal::failure_reason(&lines);
            }
            Ok(Response::Units { units })
        }
        Request::UnitAction { session, unit, action } => {
            let need = if action.needs_reauth(&unit) { Need::Elevated } else { Need::Admin };
            let s = require!(agent, &session, need);
            if !proto::validate::unit_name(&unit) {
                return Ok(err(ErrorCode::Invalid, "invalid unit name"));
            }
            info!(user = %s.username, %unit, ?action, "unit action");
            if !agent.mock {
                systemd::unit_action(&unit, action).await?;
            }
            Ok(Response::Ok)
        }
        Request::ResetAllFailed { session } => {
            let s = require!(agent, &session, Need::Admin);
            info!(user = %s.username, "reset-failed (all units)");
            if !agent.mock {
                systemd::reset_all_failed().await?;
            }
            Ok(Response::Ok)
        }
        Request::Journal { session, unit, lines } => {
            require!(agent, &session, Need::Admin);
            if let Some(u) = &unit {
                if !proto::validate::unit_name(u) {
                    return Ok(err(ErrorCode::Invalid, "invalid unit name"));
                }
            }
            let lines = lines.clamp(1, 5000);
            let out = if agent.mock { mock::journal(unit.as_deref(), lines) } else {
                journal::tail(unit.as_deref(), lines).await?
            };
            Ok(Response::Journal { lines: out })
        }

        Request::RaidStatus { session } => {
            require!(agent, &session, Need::Viewer);
            Ok(Response::Raid { arrays: arrays(agent).await? })
        }
        Request::Disks { session, refresh } => {
            require!(agent, &session, Need::Viewer);
            Ok(Response::Disks { disks: agent.disks.list(refresh).await? })
        }
        Request::DiskHistory { session, disk } => {
            require!(agent, &session, Need::Viewer);
            if !proto::validate::disk_name(&disk) {
                return Ok(err(ErrorCode::Invalid, "invalid disk name"));
            }
            Ok(Response::DiskHistory { samples: agent.disks.history(&disk) })
        }
        Request::RaidAction { session, array, action } => {
            // Repair rewrites data on disk: re-auth. Check and stop only read / cancel.
            let need = if action == RaidAction::Repair { Need::Elevated } else { Need::Admin };
            let s = require!(agent, &session, need);
            if !proto::validate::md_name(&array) {
                return Ok(err(ErrorCode::Invalid, "invalid array name"));
            }
            info!(user = %s.username, %array, ?action, "RAID scrub action");
            if agent.mock {
                let busy = arrays(agent).await?.into_iter().any(|a| a.name == array && a.sync.as_ref().is_some_and(|s| s.action != "check" && s.action != "repair"));
                if busy && action != RaidAction::Stop {
                    return Ok(err(ErrorCode::Invalid, format!("{array} is busy (recover); wait for it to finish first")));
                }
                let mut m = agent.mock_scrubs.lock().unwrap();
                match action {
                    RaidAction::Stop => drop(m.remove(&array)),
                    a => drop(m.insert(array, (a, std::time::Instant::now()))),
                }
                return Ok(Response::Ok);
            }
            match mdstat::sync_action(&array, action).await {
                Ok(()) => Ok(Response::Ok),
                Err(e) => Ok(err(ErrorCode::Invalid, format!("{e:#}"))),
            }
        }
        Request::RaidMember { session, array, device, member_op, with } => {
            // Changes what's in the array (and may partition a disk): re-auth.
            let s = require!(agent, &session, Need::Elevated);
            let valid = proto::validate::md_name(&array)
                && proto::validate::block_name(&device)
                && with.as_deref().is_none_or(proto::validate::block_name);
            if !valid {
                return Ok(err(ErrorCode::Invalid, "invalid array or device name"));
            }
            let Some(arr) = arrays(agent).await?.into_iter().find(|a| a.name == array) else {
                return Ok(err(ErrorCode::Invalid, format!("no array {array}")));
            };
            info!(user = %s.username, %array, %device, ?member_op, ?with, "RAID member operation");
            let cands = candidates(agent, Some(&arr)).await?;
            let result = if agent.mock {
                agent.mock_raid.lock().unwrap().member_op(&array, &device, member_op, with.as_deref(), &cands)
            } else {
                raidops::member_op(&arr, &device, member_op, with.as_deref(), &cands).await
            };
            match result {
                Ok(message) => {
                    info!(%array, %device, "{message}");
                    Ok(Response::Done { message })
                }
                Err(e) => Ok(err(ErrorCode::Invalid, format!("{e:#}"))),
            }
        }
        Request::RaidCandidates { session, array } => {
            require!(agent, &session, Need::Admin);
            // "new": devices for creating an array.
            if array == "new" {
                return Ok(Response::RaidCandidates { candidates: candidates(agent, None).await? });
            }
            if !proto::validate::md_name(&array) {
                return Ok(err(ErrorCode::Invalid, "invalid array name"));
            }
            let Some(arr) = arrays(agent).await?.into_iter().find(|a| a.name == array) else {
                return Ok(err(ErrorCode::Invalid, format!("no array {array}")));
            };
            Ok(Response::RaidCandidates { candidates: candidates(agent, Some(&arr)).await? })
        }
        Request::RaidStability { session } => {
            require!(agent, &session, Need::Viewer);
            let disks = agent.disks.list(false).await?;
            let out = if agent.mock { agent.mock_raid.lock().unwrap().stability(&disks) } else { raidops::stability(&disks).await };
            Ok(Response::RaidStability { disks: out })
        }
        Request::FixTimeouts { session, disk } => {
            let s = require!(agent, &session, Need::Elevated);
            if !proto::validate::disk_name(&disk) {
                return Ok(err(ErrorCode::Invalid, "invalid disk name"));
            }
            let disks = agent.disks.list(false).await?;
            let Some(d) = disks.iter().find(|d| d.name == disk) else {
                return Ok(err(ErrorCode::Invalid, format!("unknown disk {disk}")));
            };
            info!(user = %s.username, %disk, "fix disk timeouts");
            let one = std::slice::from_ref(d);
            let result = if agent.mock {
                let mut m = agent.mock_raid.lock().unwrap();
                match m.stability(one).pop().and_then(|x| x.fix) {
                    Some(_) => {
                        m.fix(&disk);
                        Ok(format!("Fixed error handling on {disk} (kept across reboots)"))
                    }
                    None => Err(anyhow::anyhow!("nothing to fix on {disk}")),
                }
            } else {
                match raidops::stability(one).await.pop() {
                    Some(st) => raidops::fix_timeouts(&st, &d.serial).await,
                    None => Err(anyhow::anyhow!("{disk} is not in an array")),
                }
            };
            match result {
                Ok(message) => Ok(Response::Done { message }),
                Err(e) => Ok(err(ErrorCode::Invalid, format!("{e:#}"))),
            }
        }
        Request::Shares { session } => {
            require!(agent, &session, Need::Viewer);
            let units = if agent.mock { mock::units() } else { systemd::list_units().await.unwrap_or_default() };
            let active = |n: &str| units.iter().any(|u| u.name == n && u.active_state == "active");
            Ok(Response::Shares(agent.shares.info(active("smbd.service"), active("nfs-server.service")).await?))
        }
        Request::SaveSmbShare { session, etag, original, share } => {
            let s = require!(agent, &session, Need::Elevated);
            if !share.path.contains('%') && !agent.shares.path_info(&share.path).is_some_and(|p| p.exists) {
                return Ok(err(ErrorCode::Invalid, format!("folder {} doesn't exist", share.path)));
            }
            let note = match &original {
                None => format!("Added SMB share {}", share.name),
                Some(o) if o != &share.name => format!("Renamed SMB share {o} to {}", share.name),
                Some(_) => format!("Edited SMB share {}", share.name),
            };
            info!(user = %s.username, "{note}");
            let r = agent
                .shares
                .update(ShareFile::Samba, &etag, note, |text| {
                    let mut c = smbconf::Conf::parse(text);
                    c.save_share(original.as_deref(), &share)?;
                    Ok(c.text())
                })
                .await;
            Ok(done(r))
        }
        Request::DeleteSmbShare { session, etag, name } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %name, "delete SMB share");
            let r = agent
                .shares
                .update(ShareFile::Samba, &etag, format!("Removed SMB share {name}"), |text| {
                    let mut c = smbconf::Conf::parse(text);
                    c.delete_share(&name)?;
                    Ok(c.text())
                })
                .await;
            Ok(done(r))
        }
        Request::SaveNfsExport { session, etag, original, export } => {
            let s = require!(agent, &session, Need::Elevated);
            if !agent.shares.path_info(&export.path).is_some_and(|p| p.exists) {
                return Ok(err(ErrorCode::Invalid, format!("folder {} doesn't exist", export.path)));
            }
            let note = if original.is_some() { format!("Edited NFS export {}", export.path) } else { format!("Added NFS export {}", export.path) };
            info!(user = %s.username, "{note}");
            let r = agent
                .shares
                .update(ShareFile::Exports, &etag, note, |text| {
                    let mut x = exports::Exports::parse(text);
                    x.save(original.as_deref(), &export)?;
                    Ok(x.text())
                })
                .await;
            Ok(done(r))
        }
        Request::DeleteNfsExport { session, etag, path } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %path, "delete NFS export");
            let r = agent
                .shares
                .update(ShareFile::Exports, &etag, format!("Removed NFS export {path}"), |text| {
                    let mut x = exports::Exports::parse(text);
                    x.delete(&path)?;
                    Ok(x.text())
                })
                .await;
            Ok(done(r))
        }
        Request::ShareBackups { session, file } => {
            require!(agent, &session, Need::Admin);
            Ok(Response::ShareBackups { backups: agent.shares.backups(file) })
        }
        Request::RestoreShareBackup { session, file, id } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, ?file, %id, "restore share config backup");
            Ok(done(agent.shares.restore(file, &id).await))
        }
        Request::ListDirs { session, path } => {
            require!(agent, &session, Need::Admin);
            match agent.shares.list_dirs(&path) {
                Ok((path, dirs)) => Ok(Response::Dirs { path, dirs }),
                Err(e) => Ok(err(ErrorCode::Invalid, format!("{e:#}"))),
            }
        }
        Request::CreateRaid { session, level, disks, name } => {
            let s = require!(agent, &session, Need::Elevated);
            if !disks.iter().all(|d| proto::validate::block_name(d)) {
                return Ok(err(ErrorCode::Invalid, "invalid device name"));
            }
            info!(user = %s.username, %level, ?disks, %name, "create RAID array");
            let r = if agent.mock {
                agent.mock_raid.lock().unwrap().create(&level, &disks, &name)
            } else {
                async {
                    let tree = raidops::block_tree().await?;
                    let mut used: Vec<String> = arrays(agent).await?.into_iter().map(|a| a.name).collect();
                    used.extend((0..128).map(|i| format!("md{i}")).filter(|m| std::path::Path::new(&format!("/dev/{m}")).exists()));
                    let plan = raidops::plan_create(&level, &disks, &name, &tree, &used)?;
                    raidops::create(&plan, &name).await
                }
                .await
            };
            Ok(done(r))
        }
        Request::StopRaid { session, array } => {
            let s = require!(agent, &session, Need::Elevated);
            if !proto::validate::md_name(&array) {
                return Ok(err(ErrorCode::Invalid, "invalid array name"));
            }
            info!(user = %s.username, %array, "stop RAID array");
            let r = if agent.mock {
                agent.mock_raid.lock().unwrap().stop(&array)
            } else {
                async {
                    let arr = arrays(agent).await?.into_iter().find(|a| a.name == array).ok_or_else(|| anyhow::anyhow!("no array {array}"))?;
                    raidops::check_stop(&arr, &raidops::block_tree().await?)?;
                    raidops::stop(&array).await
                }
                .await
            };
            Ok(done(r))
        }
        Request::WipeDisk { session, disk, confirm } => {
            let s = require!(agent, &session, Need::Elevated);
            if !proto::validate::disk_name(&disk) {
                return Ok(err(ErrorCode::Invalid, "invalid disk name"));
            }
            info!(user = %s.username, %disk, "wipe disk");
            let r = if agent.mock {
                agent.mock_raid.lock().unwrap().wipe(&disk, &confirm)
            } else {
                async {
                    let tree = raidops::block_tree().await?;
                    raidops::check_wipe(&disk, &confirm, &tree)?;
                    raidops::wipe(&disk, &tree).await
                }
                .await
            };
            Ok(done(r))
        }
        Request::GrowRaid { session, array, kind } => {
            let s = require!(agent, &session, Need::Elevated);
            if !proto::validate::md_name(&array) {
                return Ok(err(ErrorCode::Invalid, "invalid array name"));
            }
            info!(user = %s.username, %array, ?kind, "grow RAID array");
            let r = if agent.mock {
                agent.mock_raid.lock().unwrap().grow(&array, kind)
            } else {
                async {
                    let arr = arrays(agent).await?.into_iter().find(|a| a.name == array).ok_or_else(|| anyhow::anyhow!("no array {array}"))?;
                    raidops::grow(&arr, kind).await
                }
                .await
            };
            Ok(done(r))
        }
        Request::Volumes { session } => {
            require!(agent, &session, Need::Viewer);
            let (volumes, fstab_etag, _) = volumes(agent).await?;
            Ok(Response::Volumes { volumes, fstab_etag })
        }
        Request::MakeFs { session, device, fstype, label } => {
            let s = require!(agent, &session, Need::Elevated);
            let (vols, _, _) = volumes(agent).await?;
            let Some(v) = vols.into_iter().find(|v| !v.device.is_empty() && v.device == device) else {
                return Ok(err(ErrorCode::Invalid, format!("unknown device {device}")));
            };
            if let Err(e) = mounts::check_mkfs(&v, &fstype, &label) {
                return Ok(err(ErrorCode::Invalid, format!("{e:#}")));
            }
            info!(user = %s.username, %device, %fstype, %label, "create filesystem");
            let r = if agent.mock { Ok(agent.mock_raid.lock().unwrap().mkfs(&device, &fstype, &label)) } else { mounts::mkfs(&device, &fstype, &label).await };
            Ok(done(r))
        }
        Request::Mount { session, etag, device, mountpoint, options } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %device, %mountpoint, %options, "mount");
            Ok(done(mount(agent, &etag, &device, &mountpoint, &options).await))
        }
        Request::Unmount { session, etag, mountpoint, remove_entry } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %mountpoint, remove_entry, "unmount");
            Ok(done(unmount(agent, &etag, &mountpoint, remove_entry).await))
        }
        Request::ExpandFs { session, device } => {
            let s = require!(agent, &session, Need::Elevated);
            let (vols, _, _) = volumes(agent).await?;
            let Some(v) = vols.into_iter().find(|v| !v.device.is_empty() && v.device == device) else {
                return Ok(err(ErrorCode::Invalid, format!("unknown device {device}")));
            };
            if !v.can_expand || v.system {
                return Ok(err(ErrorCode::Invalid, "this filesystem already fills its device"));
            }
            info!(user = %s.username, %device, "expand filesystem");
            let r = if agent.mock { Ok(format!("{} now fills /dev/{device}", v.mountpoint.unwrap_or_default())) } else { mounts::expand(&v).await };
            Ok(done(r))
        }
        // ---------------- Docker ----------------
        Request::Docker { session } => {
            require!(agent, &session, Need::Viewer);
            // First: it also finishes the preview's install.
            let install = docker::install_job(agent.docker, agent.software);
            let mut o = docker::overview(agent.docker, agent.docker_state).await;
            o.install = install;
            Ok(Response::Docker(o))
        }
        Request::Security { session, hours } => {
            // Admin: it lists user names and where people log in from.
            require!(agent, &session, Need::Admin);
            Ok(Response::Security(security::overview(&agent.security, agent.fail2ban, agent.software, hours).await))
        }
        Request::Fail2banSetup { session } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, "install/start fail2ban");
            Ok(done(fail2ban::setup(agent.fail2ban, agent.software).await))
        }
        Request::Fail2banBan { session, jail, ip } => {
            let s = require!(agent, &session, Need::Admin);
            info!(user = %s.username, %jail, %ip, "fail2ban ban");
            Ok(done(fail2ban::ban(agent.fail2ban, &jail, &ip).await))
        }
        Request::Fail2banUnban { session, jail, ip } => {
            // Lifting a ban lowers the defenses: fresh password.
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %jail, %ip, "fail2ban unban");
            Ok(done(fail2ban::unban(agent.fail2ban, &jail, &ip).await))
        }
        Request::Fail2banJail { session, jail } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, ?jail, "fail2ban jail settings");
            Ok(done(fail2ban::configure_jail(agent.fail2ban, &jail).await))
        }
        Request::WireGuard { session } => {
            // Admin: client names and where they connect from.
            require!(agent, &session, Need::Admin);
            Ok(Response::WireGuard(wireguard::overview(agent.wireguard, agent.software).await))
        }
        Request::WgInstall { session } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, "install WireGuard");
            Ok(done(wireguard::install(agent.wireguard, agent.software).await))
        }
        Request::WgCreate { session, spec } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, name = %spec.name, port = spec.port, "create WireGuard tunnel");
            Ok(done(wireguard::create(agent.wireguard, &spec).await))
        }
        Request::WgSettings { session, iface, settings } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %iface, ?settings, "WireGuard settings");
            Ok(done(wireguard::settings(agent.wireguard, &iface, &settings).await))
        }
        Request::WgAction { session, iface, action } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %iface, %action, "WireGuard tunnel");
            Ok(done(wireguard::action(agent.wireguard, &iface, &action).await))
        }
        Request::WgAddPeer { session, iface, name, full_tunnel } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %iface, %name, full_tunnel, "WireGuard add client");
            Ok(match wireguard::add_peer(agent.wireguard, &iface, &name, full_tunnel).await {
                Ok(c) => Response::WgClient(c),
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::WgRemovePeer { session, iface, public_key } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %iface, %public_key, "WireGuard remove client");
            Ok(done(wireguard::remove_peer(agent.wireguard, &iface, &public_key).await))
        }
        Request::WgPeerConfig { session, iface, public_key } => {
            // It holds the client's private key.
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %iface, %public_key, "WireGuard show client config");
            Ok(match wireguard::peer_config(agent.wireguard, &iface, &public_key).await {
                Ok(c) => Response::WgClient(c),
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::UiLayout { session } => {
            require!(agent, &session, Need::Viewer);
            let layout = std::fs::read_to_string(&agent.ui_layout).ok().and_then(|s| serde_json::from_str::<UiLayout>(&s).ok()).filter(UiLayout::valid).unwrap_or_default();
            Ok(Response::UiLayout(layout))
        }
        Request::SetUiLayout { session, layout } => {
            let s = require!(agent, &session, Need::Admin);
            if !layout.valid() {
                return Ok(err(ErrorCode::Invalid, "invalid page list"));
            }
            info!(user = %s.username, hidden = ?layout.hidden, "sidebar layout");
            let tmp = agent.ui_layout.with_extension("tmp");
            let r = std::fs::write(&tmp, serde_json::to_string_pretty(&layout)?).and_then(|_| std::fs::rename(&tmp, &agent.ui_layout));
            Ok(done(r.map(|_| "Sidebar saved".to_string()).map_err(anyhow::Error::from)))
        }
        Request::WgAddV6 { session, iface } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %iface, "WireGuard add IPv6 to client configs");
            Ok(done(wireguard::add_v6(agent.wireguard, &iface).await))
        }
        Request::WgRotatePeer { session, iface, public_key } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %iface, %public_key, "WireGuard new client keys");
            Ok(match wireguard::rotate_peer(agent.wireguard, &iface, &public_key).await {
                Ok(c) => Response::WgClient(c),
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::WgRotateServer { session, iface, clients } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %iface, clients, "WireGuard new server key");
            Ok(done(wireguard::rotate_server(agent.wireguard, &iface, clients).await))
        }
        Request::WgImport { session, iface, dir } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %iface, %dir, "WireGuard import client configs");
            Ok(done(wireguard::import(agent.wireguard, &iface, &dir).await))
        }
        Request::Fail2banIgnore { session, ips } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, ?ips, "fail2ban ignore list");
            Ok(done(fail2ban::set_ignore(agent.fail2ban, &ips).await))
        }
        Request::Podman { session } => {
            require!(agent, &session, Need::Viewer);
            Ok(Response::Podman(agent.podman.overview().await))
        }
        Request::ContainerDetail { session, id, engine } => {
            // Admin: the environment often holds passwords and API keys.
            require!(agent, &session, Need::Admin);
            if !proto::validate::container_ref(&id) {
                return Ok(err(ErrorCode::Invalid, "invalid container"));
            }
            let e = match engine_of(&agent, &engine).await {
                Ok(e) => e,
                Err(r) => return Ok(r),
            };
            Ok(
                match docker::detail(e, engine_state(&agent, &engine), &id).await {
                    Ok(d) => Response::ContainerDetail(d),
                    Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
                },
            )
        }
        Request::ContainerLogs { session, id, tail, engine } => {
            require!(agent, &session, Need::Admin);
            if !proto::validate::container_ref(&id) {
                return Ok(err(ErrorCode::Invalid, "invalid container"));
            }
            let e = match engine_of(&agent, &engine).await {
                Ok(e) => e,
                Err(r) => return Ok(r),
            };
            Ok(match docker::logs(e, &id, tail).await {
                Ok(lines) => Response::ContainerLogs { lines },
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::ContainerAction {
            session,
            id,
            action,
            engine,
        } => {
            let s = require!(
                agent,
                &session,
                // Like services and VMs: stopping or restarting needs a recent re-auth.
                if action == proto::ContainerOp::Start {
                    Need::Admin
                } else {
                    Need::Elevated
                }
            );
            if !proto::validate::container_ref(&id) {
                return Ok(err(ErrorCode::Invalid, "invalid container"));
            }
            let e = match engine_of(&agent, &engine).await {
                Ok(e) => e,
                Err(r) => return Ok(r),
            };
            info!(user = %s.username, %id, ?action, %engine, "container action");
            Ok(done(docker::action(e, &id, action).await))
        }
        Request::CheckUpdates { session } => {
            let s = require!(agent, &session, Need::Admin);
            info!(user = %s.username, "docker: check for updates");
            Ok(done(docker::check_updates(agent.docker).await))
        }
        Request::RecreateContainer {
            session,
            id,
            pull,
            watchtower,
            engine,
        } => {
            let s = require!(agent, &session, Need::Elevated);
            if !proto::validate::container_ref(&id) {
                return Ok(err(ErrorCode::Invalid, "invalid container"));
            }
            if !engine.is_empty() {
                if !proto::validate::engine_id(&engine) {
                    return Ok(err(ErrorCode::Invalid, "invalid container engine"));
                }
                info!(user = %s.username, %id, pull, %engine, "podman: update container");
                return Ok(done(agent.podman.update(&engine, &id, pull).await));
            }
            info!(user = %s.username, %id, pull, ?watchtower, "recreate container");
            Ok(done(match watchtower {
                Some(on) => docker::set_auto_update(agent.docker, &id, on).await,
                None => docker::recreate(agent.docker, &id, pull, |_| {}).await,
            }))
        }
        Request::SetAutoUpdate { session, id, on, engine } => {
            let s = require!(agent, &session, Need::Elevated);
            if !proto::validate::container_ref(&id) {
                return Ok(err(ErrorCode::Invalid, "invalid container"));
            }
            if !engine.is_empty() {
                if !proto::validate::engine_id(&engine) {
                    return Ok(err(ErrorCode::Invalid, "invalid container engine"));
                }
                info!(user = %s.username, %id, on, %engine, "podman: auto-update");
                return Ok(done(agent.podman.set_auto_update(&engine, &id, on).await));
            }
            info!(user = %s.username, %id, on, "watchtower opt-in");
            Ok(done(docker::set_auto_update(agent.docker, &id, on).await))
        }
        Request::Images { session, engine } => {
            require!(agent, &session, Need::Viewer);
            let e = match engine_of(&agent, &engine).await {
                Ok(e) => e,
                Err(r) => return Ok(r),
            };
            Ok(match docker::images(e).await {
                Ok(images) => Response::Images { images },
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::RemoveImage { session, id, engine } => {
            let s = require!(agent, &session, Need::Elevated);
            if !proto::validate::image_id(&id) {
                return Ok(err(ErrorCode::Invalid, "invalid image id"));
            }
            let e = match engine_of(&agent, &engine).await {
                Ok(e) => e,
                Err(r) => return Ok(r),
            };
            info!(user = %s.username, %id, %engine, "remove image");
            Ok(done(docker::remove_image(e, &id).await))
        }
        Request::PruneImages { session, all, engine } => {
            let s = require!(agent, &session, Need::Elevated);
            let e = match engine_of(&agent, &engine).await {
                Ok(e) => e,
                Err(r) => return Ok(r),
            };
            info!(user = %s.username, all, %engine, "prune images");
            Ok(done(docker::prune_images(e, all).await))
        }
        Request::DockerVolumes { session } => {
            require!(agent, &session, Need::Viewer);
            Ok(match docker::volumes(agent.docker).await {
                Ok(volumes) => Response::DockerVolumes { volumes },
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::RemoveDockerVolume { session, name } => {
            let s = require!(agent, &session, Need::Elevated);
            if !proto::validate::docker_volume(&name) {
                return Ok(err(ErrorCode::Invalid, "invalid volume name"));
            }
            info!(user = %s.username, %name, "remove docker volume");
            Ok(done(docker::remove_volume(agent.docker, &name).await))
        }
        Request::PruneDockerVolumes { session } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, "prune docker volumes");
            Ok(done(docker::prune_volumes(agent.docker).await))
        }
        Request::WatchtowerRunNow { session } => {
            let s = require!(agent, &session, Need::Admin);
            info!(user = %s.username, "watchtower run now");
            Ok(done(
                docker::run_now(agent.docker, agent.docker_state).await,
            ))
        }
        Request::ConfigureWatchtower { session, settings } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, ?settings, "configure watchtower");
            Ok(done(
                docker::configure_watchtower(agent.docker, &settings).await,
            ))
        }
        Request::SetupWatchtower {
            session,
            image,
            settings,
        } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %image, ?settings, "set up watchtower");
            Ok(done(
                docker::setup_watchtower(agent.docker, &image, &settings).await,
            ))
        }
        Request::Elevate { session } => {
            require!(agent, &session, Need::Elevated);
            Ok(Response::Ok)
        }
        Request::ExecAttach { .. } => Ok(err(ErrorCode::Invalid, "terminal requests are handled per connection")),
        Request::PodmanAutoUpdate { session, engine, action } => {
            let s = require!(agent, &session, Need::Elevated);
            if engine.is_empty() || !proto::validate::engine_id(&engine) || !["on", "off", "run"].contains(&action.as_str()) {
                return Ok(err(ErrorCode::Invalid, "invalid request"));
            }
            info!(user = %s.username, %engine, %action, "podman: auto-update timer");
            Ok(done(agent.podman.timer(&engine, &action).await))
        }
        Request::CreateContainer { session, spec, engine } => {
            let s = require!(agent, &session, Need::Elevated);
            if !engine.is_empty() {
                if !proto::validate::engine_id(&engine) {
                    return Ok(err(ErrorCode::Invalid, "invalid container engine"));
                }
                info!(user = %s.username, name = %spec.name, image = %spec.image, %engine, "podman: create container");
                return Ok(done(agent.podman.create(&engine, &spec).await));
            }
            info!(user = %s.username, name = %spec.name, image = %spec.image, "create container");
            Ok(done(docker::create_container(agent.docker, &spec).await))
        }
        Request::Software { session } => {
            require!(agent, &session, Need::Viewer);
            Ok(Response::Software(software::overview(agent.software).await))
        }
        Request::SelfUpdate { session, check } => {
            if check {
                require!(agent, &session, Need::Admin);
            } else {
                require!(agent, &session, Need::Viewer);
            }
            Ok(Response::SelfUpdate(selfupdate::status(agent.selfupdate, agent.software, check).await))
        }
        Request::SelfUpdateInstall { session, tag } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %tag, "self update");
            Ok(done(selfupdate::install(agent.selfupdate, agent.software, &tag).await))
        }
        Request::AptRefresh { session } => {
            let s = require!(agent, &session, Need::Admin);
            info!(user = %s.username, "apt refresh");
            Ok(done(software::refresh(agent.software).await))
        }
        Request::AptUpgrade { session, packages } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, ?packages, "apt upgrade");
            Ok(done(software::upgrade(agent.software, packages).await))
        }
        Request::AptAutoremove { session } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, "apt autoremove");
            Ok(done(software::autoremove(agent.software).await))
        }
        Request::Reboot { session } => {
            let s = require!(agent, &session, Need::Elevated);
            warn!(user = %s.username, "reboot requested");
            Ok(done(software::reboot(agent.software).await))
        }
        Request::Users { session } => {
            let s = require!(agent, &session, Need::Admin);
            Ok(Response::Users(agent.users.db().await?.overview(&s.username)))
        }
        Request::CreateUser { session, user } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, name = %user.name, groups = ?user.groups, samba = user.samba, "create user");
            let name = user.name.clone();
            Ok(done(agent.users.change(&s.username, |db| users::plan_create(db, &user), |_| format!("Created user {name}")).await))
        }
        Request::UpdateUser { session, name, full_name, login, groups } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %name, ?groups, login, "update user");
            Ok(done(agent.users.change(&s.username, |db| users::plan_update(db, &name, &full_name, login, &groups), |_| format!("Saved {name}")).await))
        }
        Request::SetPassword { session, name, password, unix, samba } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %name, unix, samba, "set password");
            let what = match (unix, samba) { (true, true) => "Login and Samba passwords", (false, true) => "Samba password", _ => "Password" };
            Ok(done(agent.users.change(&s.username, |db| users::plan_password(db, &name, &password, unix, samba), |_| format!("{what} changed for {name}")).await))
        }
        Request::SetUserEnabled { session, name, enabled } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %name, enabled, "enable/disable user");
            Ok(done(agent.users.change(&s.username, |db| users::plan_enabled(db, &s.username, &name, enabled), |_| format!("{name} {}", if enabled { "enabled" } else { "disabled" })).await))
        }
        Request::DeleteUser { session, name, remove_home } => {
            let s = require!(agent, &session, Need::Elevated);
            warn!(user = %s.username, %name, remove_home, "delete user");
            Ok(done(agent.users.change(&s.username, |db| users::plan_delete(db, &s.username, &name, remove_home), |_| format!("Deleted {name}{}", if remove_home { " and their home folder" } else { "" })).await))
        }
        Request::SetSambaUser { session, name, enabled, password } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %name, enabled, "samba account");
            Ok(done(agent.users.change(&s.username, |db| users::plan_samba(db, &name, enabled, password.as_ref()), |_| format!("Samba account {} for {name}", if enabled { "saved" } else { "removed" })).await))
        }
        Request::CreateGroup { session, name } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %name, "create group");
            Ok(done(agent.users.change(&s.username, |db| users::plan_group_create(db, &name), |_| format!("Created group {name}")).await))
        }
        Request::DeleteGroup { session, name } => {
            let s = require!(agent, &session, Need::Elevated);
            warn!(user = %s.username, %name, "delete group");
            Ok(done(agent.users.change(&s.username, |db| users::plan_group_delete(db, &name), |_| format!("Deleted group {name}")).await))
        }
        Request::SetGroupMembers { session, name, members } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %name, ?members, "set group members");
            Ok(done(agent.users.change(&s.username, |db| users::plan_members(db, &name, &members), |_| format!("Saved members of {name}")).await))
        }
        Request::Vms { session } => {
            require!(agent, &session, Need::Admin);
            Ok(Response::Vms(incus::overview(agent.incus, agent.software).await))
        }
        Request::VmImages { session, refresh } => {
            require!(agent, &session, Need::Admin);
            Ok(match incus::images(agent.incus, refresh).await {
                Ok(images) => Response::VmImages { images, error: None },
                Err(e) => Response::VmImages { images: vec![], error: Some(format!("{e:#}")) },
            })
        }
        Request::SetupIncus { session, storage } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, ?storage, "set up incus");
            Ok(done(incus::setup(agent.incus, agent.software, storage).await))
        }
        Request::CreateVm { session, spec } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, name = %spec.name, image = %spec.image, "create VM");
            Ok(done(incus::create(agent.incus, agent.software, spec).await))
        }
        Request::VmAction { session, name, action } => {
            let need = if matches!(action, VmAction::Start) { Need::Admin } else { Need::Elevated };
            let s = require!(agent, &session, need);
            info!(user = %s.username, %name, ?action, "VM action");
            Ok(done(incus::action(agent.incus, &name, action).await))
        }
        Request::DeleteVm { session, name } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %name, "delete VM");
            Ok(done(incus::delete(agent.incus, &name).await))
        }
        Request::VmSnapshot { session, name, snap_op, snapshot } => {
            let need = if snap_op == VmSnapshotOp::Create { Need::Admin } else { Need::Elevated };
            let s = require!(agent, &session, need);
            info!(user = %s.username, %name, ?snap_op, %snapshot, "VM snapshot");
            Ok(done(incus::snapshot(agent.incus, &name, snap_op, &snapshot).await))
        }
        Request::SetVmLimits { session, name, limits } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, %name, ?limits, "VM limits");
            Ok(done(incus::set_limits(agent.incus, agent.software, &name, limits).await))
        }
        Request::DismissVmCreate { session, name } => {
            require!(agent, &session, Need::Admin);
            incus::dismiss(agent.incus, &name);
            Ok(Response::Ok)
        }
        Request::VmAttach { .. } | Request::HostShell { .. } | Request::JobOutput { .. } => Ok(err(ErrorCode::Invalid, "terminals need their own connection")),
        Request::FsPlaces { session } => {
            let s = require!(agent, &session, Need::Admin);
            let home = if agent.mock {
                Some("/home/alice".to_string())
            } else {
                std::fs::read_to_string("/etc/passwd").ok().and_then(|t| t.lines().find_map(|l| {
                    let f: Vec<&str> = l.split(':').collect();
                    (f.first() == Some(&s.username.as_str())).then(|| f.get(5).unwrap_or(&"").to_string())
                }))
            };
            let mut shares = vec![];
            if let Ok(info) = agent.shares.info(false, false).await {
                for sh in info.smb.map(|c| c.shares).unwrap_or_default() {
                    shares.push((sh.name, sh.path, "SMB share"));
                }
                for e in info.nfs.map(|c| c.exports).unwrap_or_default() {
                    if !shares.iter().any(|(_, p, _)| *p == e.path) {
                        shares.push((e.path.rsplit('/').next().unwrap_or("").to_string(), e.path, "NFS export"));
                    }
                }
            }
            let f = agent.files;
            Ok(Response::FsPlaces { places: tokio::task::spawn_blocking(move || f.places(home, shares)).await? })
        }
        Request::FsList { session, path } => {
            require!(agent, &session, Need::Admin);
            let f = agent.files;
            Ok(match tokio::task::spawn_blocking(move || f.list(&path)).await? {
                Ok(l) => Response::FsListing(l),
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::FsStat { session, path } => {
            require!(agent, &session, Need::Admin);
            let f = agent.files;
            Ok(match tokio::task::spawn_blocking(move || f.stat(&path)).await? {
                Ok(i) => Response::FsInfo(i),
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::FsMkdir { session, path } => {
            let s = require!(agent, &session, fs_need(std::slice::from_ref(&path), &[], false));
            info!(user = %s.username, %path, "new folder");
            Ok(done(agent.files.mkdir(&path)))
        }
        Request::FsNewFile { session, path } => {
            let s = require!(agent, &session, fs_need(std::slice::from_ref(&path), &[], false));
            info!(user = %s.username, %path, "new file");
            Ok(done(agent.files.new_file(&path)))
        }
        Request::FsRename { session, path, name } => {
            let to = child(path.rsplit_once('/').map_or("/", |(d, _)| d), &name);
            let s = require!(agent, &session, fs_need(&[path.clone(), to], &[], false));
            info!(user = %s.username, %path, %name, "rename");
            Ok(done(agent.files.rename(&path, &name)))
        }
        Request::FsDelete { session, paths } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, ?paths, "delete files");
            let f = agent.files;
            Ok(done(tokio::task::spawn_blocking(move || f.delete(&paths)).await?))
        }
        Request::FsSetAttrs { session, paths, owner, group, mode, recursive } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, ?paths, ?owner, ?group, ?mode, recursive, "set file attributes");
            let f = agent.files;
            Ok(done(tokio::task::spawn_blocking(move || f.set_attrs(&paths, owner.as_deref(), group.as_deref(), mode, recursive)).await?))
        }
        Request::FsTransfer { session, kind, sources, dest, skip_identical } => {
            // Where the items land, plus (for a move) where they leave; reading them
            // counts too, or a copy to a data folder would get around the read check.
            let mut write: Vec<String> = sources.iter().map(|p| child(&dest, p.rsplit('/').next().unwrap_or(""))).collect();
            write.push(dest.clone());
            if kind == proto::FsOp::Move {
                write.extend(sources.iter().cloned());
            }
            let s = require!(agent, &session, fs_need(&write, &sources, true));
            info!(user = %s.username, ?kind, ?sources, %dest, "file transfer");
            Ok(match agent.files.transfer(kind, sources, dest, skip_identical) {
                Ok(id) => Response::FsJobStarted { id },
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::FsAccess { session, write, read, recursive } => {
            require!(agent, &session, fs_need(&write, &read, recursive));
            Ok(Response::Ok)
        }
        Request::FsJobs { session } => {
            require!(agent, &session, Need::Admin);
            Ok(Response::FsJobs { jobs: agent.files.jobs() })
        }
        Request::FsJobControl { session, id, action } => {
            require!(agent, &session, Need::Admin);
            Ok(match agent.files.control(id, action) {
                Ok(()) => Response::Ok,
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::FsResolve { session, id, choice, apply_all } => {
            require!(agent, &session, Need::Admin);
            Ok(match agent.files.resolve(id, choice, apply_all) {
                Ok(()) => Response::Ok,
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::FsPartial { session, dir, name } => {
            require!(agent, &session, Need::Admin);
            Ok(match agent.files.partial(&dir, &name) {
                Ok(size) => Response::FsPartial { size },
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::FsRead { .. } | Request::FsWrite { .. } | Request::FsZip { .. } => Ok(err(ErrorCode::Invalid, "file streams need their own connection")),
        Request::IceOverview { session } => {
            require!(agent, &session, Need::Admin);
            Ok(Response::IceOverview(iceroot::overview(agent.iceroot, agent.software).await))
        }
        Request::IceInstallTools { session } => {
            let s = require!(agent, &session, Need::Admin);
            info!(user = %s.username, "install node tools");
            Ok(done(iceroot::install_tools(agent.software).await))
        }
        Request::IceJob { session, user, network, args, passphrase, pass_kind } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, node = %user, %network, cmd = %args.join(" "), "node tool job");
            Ok(done(iceroot::start_job(agent.iceroot, &user, &network, args, passphrase.map(|p| p.0), &pass_kind).await))
        }
        Request::IceTbwSettings { session, user, settings } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, account = %user, live = settings.enabled, "root-tbw settings");
            Ok(done(iceroot::set_settings(agent.iceroot, &user, &settings).await))
        }
        Request::IceTbwPhrase { session, user, phrase } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, account = %user, "root-tbw recovery phrase");
            Ok(done(iceroot::set_phrase(agent.iceroot, &user, &phrase.0).await))
        }
        Request::IceCancel { session, user, network } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, node = %user, %network, "node tool job stopped");
            Ok(done(iceroot::cancel_job(agent.iceroot, &user, &network).await))
        }
        Request::IceDismiss { session, user, network } => {
            require!(agent, &session, Need::Admin);
            Ok(done(iceroot::dismiss_job(agent.iceroot, &user, &network).await))
        }
        Request::IceLogs { session, user, network, roles, cursor, lines } => {
            require!(agent, &session, Need::Admin);
            Ok(match iceroot::logs(agent.iceroot, &user, &network, &roles, &cursor, lines).await {
                Ok((lines, cursor)) => Response::IceLogs { lines, cursor },
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::MsOverview { session } => {
            require!(agent, &session, Need::Admin);
            Ok(Response::MsOverview(mainsail::overview(agent.mainsail, agent.software).await))
        }
        Request::MsJob { session, user, args } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, account = %user, cmd = %args.join(" "), "mainsail job");
            Ok(done(mainsail::start_job(agent.mainsail, agent.software, &user, args).await))
        }
        Request::MsSecret { session, user, phrase } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, account = %user, "mainsail validator mnemonic");
            let phrase = zeroize::Zeroizing::new(phrase.0);
            Ok(done(mainsail::set_secret(agent.mainsail, &user, &phrase).await))
        }
        Request::MsValidatorName { session, user, name } => {
            require!(agent, &session, Need::Admin);
            Ok(done(mainsail::set_name(agent.mainsail, &user, &name)))
        }
        Request::MsTbwSettings { session, user, settings } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, account = %user, live = settings.enabled, "ark-tbw settings");
            Ok(done(mainsail::set_settings(agent.mainsail, &user, &settings).await))
        }
        Request::MsTbwPhrase { session, user, phrase } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, account = %user, "ark-tbw passphrase");
            let phrase = zeroize::Zeroizing::new(phrase.0);
            Ok(done(mainsail::set_phrase(agent.mainsail, &user, &phrase).await))
        }
        Request::MsLogs { session, user, sources, cursor, lines } => {
            require!(agent, &session, Need::Admin);
            Ok(match mainsail::logs(agent.mainsail, &user, &sources, &cursor, lines).await {
                Ok((lines, cursor)) => Response::IceLogs { lines, cursor },
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::MsCancel { session, user } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, account = %user, "mainsail job stopped");
            Ok(done(mainsail::cancel_job(agent.mainsail, &user).await))
        }
        Request::MsDismiss { session, user } => {
            require!(agent, &session, Need::Admin);
            Ok(done(mainsail::dismiss_job(agent.mainsail, &user).await))
        }
        Request::ArkOverview { session } => {
            require!(agent, &session, Need::Admin);
            Ok(Response::ArkOverview(ark::overview(agent.ark, agent.mainsail, agent.software).await))
        }
        Request::ArkJob { session, user, args } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, account = %user, cmd = %args.join(" "), "ark job");
            Ok(done(ark::start_job(agent.ark, agent.software, &user, args).await))
        }
        Request::ArkSecret { session, user, phrase } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, account = %user, "ark forging passphrase");
            let phrase = zeroize::Zeroizing::new(phrase.0);
            Ok(done(ark::set_secret(agent.ark, &user, &phrase).await))
        }
        Request::ArkValidatorName { session, user, name } => {
            require!(agent, &session, Need::Admin);
            Ok(done(ark::set_name(agent.ark, &user, &name)))
        }
        Request::ArkLogs { session, user, sources, cursor, lines } => {
            require!(agent, &session, Need::Admin);
            Ok(match ark::logs(agent.ark, &user, &sources, &cursor, lines).await {
                Ok((lines, cursor)) => Response::IceLogs { lines, cursor },
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::ArkCancel { session, user } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, account = %user, "ark job stopped");
            Ok(done(ark::cancel_job(agent.ark, &user).await))
        }
        Request::ArkDismiss { session, user } => {
            require!(agent, &session, Need::Admin);
            Ok(done(ark::dismiss_job(agent.ark, &user).await))
        }
        Request::Processes { session } => {
            require!(agent, &session, Need::Admin);
            Ok(Response::Processes(procs::overview(&agent.procs, agent.docker).await))
        }
        Request::ProcessDetail { session, pid, with } => {
            require!(agent, &session, Need::Admin);
            Ok(match procs::detail(&agent.procs, agent.docker, pid, &with).await {
                Ok(d) => Response::ProcessDetail(d),
                Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
            })
        }
        Request::SignalProcess { session, pid, started, signal, tree } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, pid, ?signal, tree, "signal process");
            let st = &agent.procs;
            Ok(done(if tree {
                tokio::task::block_in_place(|| procs::signal_tree(st, pid, started, signal))
            } else {
                procs::signal(st, pid, started, signal)
            }))
        }
        Request::SignalUnit { session, units, signal } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, ?units, ?signal, "signal program");
            let st = &agent.procs;
            Ok(done(tokio::task::block_in_place(|| procs::signal_units(st, &units, signal))))
        }
        Request::ReniceProcess { session, pid, started, nice } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, pid, nice, "renice process");
            Ok(done(procs::renice(&agent.procs, pid, started, nice)))
        }
        Request::SetupDocker { session } => {
            let s = require!(agent, &session, Need::Elevated);
            info!(user = %s.username, "install/start docker");
            Ok(done(
                docker::setup_docker(agent.docker, agent.software).await,
            ))
        }
        Request::SmartTest { session, disk, kind } => {
            // A long test loads the disk for hours: same re-auth as other disruptive actions.
            let s = require!(agent, &session, Need::Elevated);
            if !proto::validate::disk_name(&disk) {
                return Ok(err(ErrorCode::Invalid, "invalid disk name"));
            }
            info!(user = %s.username, %disk, ?kind, "SMART self-test requested");
            match agent.disks.self_test(&disk, kind).await {
                Ok(()) => Ok(Response::Ok),
                Err(e) => Ok(err(ErrorCode::Invalid, format!("{e:#}"))),
            }
        }
    }
}

/// Volumes with their fstab entries, plus fstab's etag and text.
async fn volumes(agent: &Agent) -> Result<(Vec<proto::Volume>, String, String)> {
    let (etag, text) = agent.shares.current(ShareFile::Fstab).await?;
    let entries = fstab::Fstab::parse(&text).entries();
    let vols = if agent.mock {
        agent.mock_raid.lock().unwrap().volumes(&entries)
    } else {
        let mut v = mounts::build(&raidops::block_tree().await?, &entries);
        mounts::refine_expand(&mut v).await;
        v
    };
    Ok((vols, etag, text))
}

async fn mount(agent: &Agent, etag: &str, device: &str, mountpoint: &str, options: &str) -> Result<String> {
    let (vols, _, before) = volumes(agent).await?;
    let v = vols.into_iter().find(|v| !v.device.is_empty() && v.device == device).ok_or_else(|| anyhow::anyhow!("unknown device {device}"))?;
    if let Some(m) = v.mountpoint.as_deref().filter(|m| *m != mountpoint) {
        anyhow::bail!("/dev/{device} is mounted at {m}; unmount it first to move it");
    }
    let entry = mounts::entry_for(&v, mountpoint, options)?;
    let old_mp = v.fstab.as_ref().map(|e| e.mountpoint.clone()).filter(|m| m != mountpoint);
    if !agent.mock {
        mounts::prepare_dir(mountpoint)?;
    }
    let remount = v.mountpoint.is_some();
    let note = if v.fstab.is_some() { format!("Changed mount of /dev/{device} ({mountpoint})") } else { format!("Added /dev/{device} at {mountpoint}") };
    agent
        .shares
        .update(ShareFile::Fstab, etag, note.clone(), |text| {
            let mut f = fstab::Fstab::parse(text);
            if let Some(m) = &old_mp {
                f.remove(m)?;
            }
            f.upsert(&entry)?;
            Ok(f.text())
        })
        .await?;
    let mounted = if agent.mock {
        agent.mock_raid.lock().unwrap().set_mounted(device, Some(mountpoint));
        Ok(())
    } else {
        mounts::mount(mountpoint, remount.then_some(options)).await
    };
    if let Err(e) = mounted {
        // Put fstab back so a bad entry can't break the next boot.
        let (tag, _) = agent.shares.current(ShareFile::Fstab).await?;
        let _ = agent.shares.update(ShareFile::Fstab, &tag, "Rolled back: mount failed".into(), |_| Ok(before)).await;
        anyhow::bail!("{e:#}\nfstab was restored.");
    }
    Ok(if remount { format!("Updated {mountpoint}") } else { format!("Mounted /dev/{device} at {mountpoint} (and at every boot)") })
}

async fn unmount(agent: &Agent, etag: &str, mountpoint: &str, remove_entry: bool) -> Result<String> {
    let (vols, _, _) = volumes(agent).await?;
    let v = vols
        .into_iter()
        .find(|v| v.mountpoint.as_deref() == Some(mountpoint) || v.fstab.as_ref().is_some_and(|e| e.mountpoint == mountpoint))
        .ok_or_else(|| anyhow::anyhow!("nothing at {mountpoint}"))?;
    if v.system || mounts::is_system(mountpoint) {
        anyhow::bail!("system mounts aren't changed here");
    }
    if v.mountpoint.as_deref() == Some(mountpoint) {
        if agent.mock {
            let mut m = agent.mock_raid.lock().unwrap();
            if let Some(d) = m.device_at(mountpoint) {
                m.set_mounted(&d, None);
            }
        } else {
            mounts::unmount(mountpoint).await?;
        }
    }
    if remove_entry && v.fstab.is_some() {
        agent
            .shares
            .update(ShareFile::Fstab, etag, format!("Removed {mountpoint} from fstab"), |text| {
                let mut f = fstab::Fstab::parse(text);
                f.remove(mountpoint)?;
                Ok(f.text())
            })
            .await?;
        return Ok(format!("Unmounted {mountpoint} and removed it from fstab"));
    }
    Ok(format!("Unmounted {mountpoint}{}", if v.fstab.is_some() { "; it mounts again at boot" } else { "" }))
}

/// A write's outcome as a response: its note, or the reason it was refused.
fn done(r: Result<String>) -> Response {
    match r {
        Ok(message) => Response::Done { message },
        Err(e) => err(ErrorCode::Invalid, format!("{e:#}")),
    }
}

/// Current arrays, sorted by name (simulated in mock mode).
async fn arrays(agent: &Agent) -> Result<Vec<MdArray>> {
    let mut arrays = if agent.mock {
        let mut m = agent.mock_raid.lock().unwrap();
        m.tick();
        m.arrays.clone()
    } else {
        mdstat::read().await?
    };
    if agent.mock {
        mock_scrub_overlay(agent, &mut arrays);
    }
    arrays.sort_by(|a, b| mdstat::natural_cmp(&a.name, &b.name));
    Ok(arrays)
}

async fn candidates(agent: &Agent, arr: Option<&MdArray>) -> Result<Vec<proto::RaidCandidate>> {
    let disks = agent.disks.list(false).await?;
    let health = |d: &str| disks.iter().find(|x| x.name == d).map(|x| x.health);
    if agent.mock {
        Ok(agent.mock_raid.lock().unwrap().candidates(arr, health))
    } else {
        raidops::candidates_live(arr, health).await
    }
}

/// Mock mode: show a scrub started from the UI as progressing over two minutes.
fn mock_scrub_overlay(agent: &Agent, arrays: &mut [proto::MdArray]) {
    let mut scrubs = agent.mock_scrubs.lock().unwrap();
    for a in arrays.iter_mut() {
        a.mismatch_cnt.get_or_insert(0);
        a.last_sync_action.get_or_insert_with(|| "check".into());
        let Some((action, started)) = scrubs.get(&a.name).copied() else { continue };
        let pct = started.elapsed().as_secs_f32() / 120.0 * 100.0;
        let name = if action == RaidAction::Repair { "repair" } else { "check" };
        if pct >= 100.0 {
            scrubs.remove(&a.name);
            a.last_sync_action = Some(name.into());
            continue;
        }
        a.sync = Some(proto::MdSync {
            action: name.into(),
            percent: pct,
            speed_kib_s: Some(180_000),
            finish_minutes: Some((100.0 - pct) / 100.0 * 2.0),
        });
    }
}
