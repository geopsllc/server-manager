//! The Terminal page's host shell: a PTY with the signed-in user's login on it.
//! On a real server that is `login -f <user>`, so the session is set up exactly
//! like an SSH login: PAM session (logind, limits, environment, umask), motd,
//! utmp/wtmp, the user's own shell from /etc/passwd as a login shell.
//!
//! The PTY is served by two plain threads using poll(2), not by the async
//! runtime: `login` hangs the terminal up once while it starts (vhangup), and
//! tokio's readiness treats a hangup as final, which made a reader spin and
//! starve the whole agent. poll() reports the hangup only while it lasts.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::sync::mpsc;

/// How often the PTY threads look up from poll() to see if they should stop.
const TICK_MS: libc::c_int = 100;

pub struct Pty {
    master: Arc<OwnedFd>,
    stop: Arc<AtomicBool>,
    child: Mutex<Option<Child>>,
    status: Mutex<Option<ExitStatus>>,
}

/// Terminal output, and the way to send it input.
pub struct Io {
    pub output: mpsc::Receiver<Vec<u8>>,
    pub input: mpsc::Sender<Vec<u8>>,
}

fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 }
}

/// `login -f user` (real) or the developer's own login shell (mock).
pub fn login_command(user: &str, mock: bool) -> Command {
    if mock {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        let mut c = Command::new(&shell);
        c.arg("-l").env_clear().current_dir(&home);
        for k in ["HOME", "USER", "LOGNAME", "PATH", "SHELL"] {
            if let Ok(v) = std::env::var(k) {
                c.env(k, v);
            }
        }
        c.env("LANG", "en_US.UTF-8").env("TERM", "xterm-256color").env("COLORTERM", "truecolor");
        return c;
    }
    let mut c = Command::new("/bin/login");
    // login keeps only TERM; PAM (pam_env) brings in LANG, PATH and the rest.
    c.args(["-f", user]).env_clear().env("TERM", "xterm-256color").current_dir("/");
    c
}

/// A new terminal: our end (non-blocking) and the program's.
pub fn open(cols: u16, rows: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    let (mut m, mut s): (libc::c_int, libc::c_int) = (-1, -1);
    let ws = winsize(cols, rows);
    let r = unsafe {
        libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null_mut::<libc::termios>() as _, (&ws as *const libc::winsize).cast_mut() as _)
    };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(m), OwnedFd::from_raw_fd(s)) };
    unsafe {
        libc::fcntl(m, libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(s, libc::F_SETFD, libc::FD_CLOEXEC);
        let fl = libc::fcntl(m, libc::F_GETFL);
        libc::fcntl(m, libc::F_SETFL, fl | libc::O_NONBLOCK);
    }
    Ok((master, slave))
}

pub fn spawn(mut cmd: Command, cols: u16, rows: u16) -> Result<(Pty, Io)> {
    let (master, slave) = open(cols, rows).context("openpty")?;
    let master = Arc::new(master);
    cmd.stdin(Stdio::from(slave.try_clone()?)).stdout(Stdio::from(slave.try_clone()?)).stderr(Stdio::from(slave));
    unsafe {
        cmd.pre_exec(|| {
            // A session of its own, with the PTY as its controlling terminal.
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn().context("start the login shell")?;
    // Our copies of the slave end go here, so the master sees the shell hang up.
    drop(cmd);

    let stop = Arc::new(AtomicBool::new(false));
    let (out_tx, output) = mpsc::channel::<Vec<u8>>(64);
    let (input, mut in_rx) = mpsc::channel::<Vec<u8>>(64);

    let (fd, st) = (master.clone(), stop.clone());
    std::thread::Builder::new().name("pty-read".into()).spawn(move || {
        let mut buf = vec![0u8; 32768];
        while !st.load(Ordering::Relaxed) {
            if !wait(&fd, libc::POLLIN) {
                continue;
            }
            let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n > 0 {
                if out_tx.blocking_send(buf[..n as usize].to_vec()).is_err() {
                    return;
                }
            } else if n == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::EAGAIN) {
                // EIO (or EOF): nobody has the terminal open right now. Either the
                // shell is gone (the session notices and stops us) or `login` is
                // re-opening it.
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    })?;

    let (fd, st) = (master.clone(), stop.clone());
    std::thread::Builder::new().name("pty-write".into()).spawn(move || {
        while let Some(d) = in_rx.blocking_recv() {
            let mut d = &d[..];
            while !d.is_empty() {
                if st.load(Ordering::Relaxed) {
                    return;
                }
                if !wait(&fd, libc::POLLOUT) {
                    continue;
                }
                let n = unsafe { libc::write(fd.as_raw_fd(), d.as_ptr().cast(), d.len()) };
                if n > 0 {
                    d = &d[n as usize..];
                } else if io::Error::last_os_error().raw_os_error() != Some(libc::EAGAIN) {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    })?;

    Ok((Pty { master, stop, child: Mutex::new(Some(child)), status: Mutex::new(None) }, Io { output, input }))
}

/// poll() for `ev` (or a hangup/error) for up to one tick.
fn wait(fd: &OwnedFd, ev: libc::c_short) -> bool {
    let mut p = libc::pollfd { fd: fd.as_raw_fd(), events: ev, revents: 0 };
    unsafe { libc::poll(&mut p, 1, TICK_MS) > 0 }
}

impl Pty {
    /// Has the login process ended? (Reaps it.)
    pub fn exited(&self) -> bool {
        if self.status.lock().unwrap().is_some() {
            return true;
        }
        let mut c = self.child.lock().unwrap();
        match c.as_mut().map(|c| c.try_wait()) {
            Some(Ok(Some(st))) => {
                *self.status.lock().unwrap() = Some(st);
                true
            }
            Some(Ok(None)) => false,
            _ => true,
        }
    }

    pub fn exit_code(&self) -> String {
        self.status.lock().unwrap().and_then(|s| s.code()).map(|c| c.to_string()).unwrap_or_default()
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let ws = winsize(cols.clamp(10, 500), rows.clamp(5, 300));
        unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ as _, &ws) };
    }
}

impl Drop for Pty {
    /// The threads stop within a tick and the last copy of the master closes,
    /// which hangs up the terminal (SIGHUP to the session, like a dropped SSH
    /// connection). The login process is reaped in the background.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let Some(mut child) = self.child.lock().unwrap().take() else { return };
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGHUP) };
        std::thread::spawn(move || {
            for _ in 0..50 {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}
