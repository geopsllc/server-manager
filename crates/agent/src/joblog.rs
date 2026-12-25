//! Background jobs' output, as a terminal shows it.
//!
//! A job runs in its own systemd unit under `server-manager-agent job-pty` (this binary):
//! the command gets a terminal for its output, so it prints as it goes, with its colours
//! and progress bars, and everything it prints goes to the job's log file as it is. The
//! terminal isn't the command's controlling one and its input is /dev/null, so a program
//! that wants to ask something fails at once instead of waiting for an answer.
//!
//! Pages follow the log over a WebSocket ([`follow`]): what's there first, then live.

use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::Result;
use proto::framing::{self, Conn, EXEC_DATA, EXEC_EXIT};
use tokio::net::UnixStream;

/// The terminal's size; the page shows one of the same size (JobTerminal.svelte), so what
/// redraws in place there redraws in place here.
pub const COLS: u16 = 110;
pub const ROWS: u16 = 34;
/// The first argument that makes this binary the helper.
pub const ARG: &str = "job-pty";
/// At most this much of a long log is replayed, once its overwritten lines are left out.
const REPLAY: u64 = 1 << 20;
/// At most this much of it is read for that.
const REPLAY_READ: u64 = 32 << 20;
const POLL: Duration = Duration::from_millis(120);
/// How many checks in a row (a second apart) must find the unit stopped, with no exit code
/// in its log, before the job counts as stopped.
const GONE_CHECKS: u32 = 4;
/// Lines of plain output kept in a job's own record (the page streams the rest).
pub const TAIL: usize = 20;

/// Nothing here can page or prompt: there's nobody to press a key.
const ENV: &[(&str, &str)] = &[
    ("TERM", "xterm-256color"),
    ("PAGER", "cat"),
    ("SYSTEMD_PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("MANPAGER", "cat"),
    ("GIT_TERMINAL_PROMPT", "0"),
];

// ---------- the helper ----------

/// This binary's path (an update replaces it under a running agent).
pub fn exe() -> String {
    let p = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    p.strip_suffix(" (deleted)").map(String::from).unwrap_or(p)
}

/// The command line that runs a command in the helper: `title` is printed first, on its own
/// line, and `exit` followed by the exit code last.
pub fn wrap(title: &str, exit: &str) -> Vec<String> {
    vec![exe(), ARG.into(), "--title".into(), title.into(), "--exit".into(), exit.into(), "--".into()]
}

/// `job-pty [--title LINE] [--exit MARK] -- PROGRAM ARGS…`: run it in a terminal, copy what
/// it prints to stdout, exit with its code.
pub fn main(mut args: std::env::ArgsOs) -> i32 {
    let (mut title, mut exit) = (None, None);
    loop {
        match args.next() {
            Some(a) if a == "--title" => title = args.next(),
            Some(a) if a == "--exit" => exit = args.next(),
            Some(a) if a == "--" => break,
            _ => {
                eprintln!("usage: {ARG} [--title LINE] [--exit MARK] -- PROGRAM [ARG...]");
                return 2;
            }
        }
    }
    let Some(prog) = args.next() else { return 2 };
    // Unbuffered: every piece reaches the log as it's printed.
    let mut out = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(1) });
    if let Some(t) = title {
        let _ = writeln!(out, "{}", t.to_string_lossy());
    }
    let mut cmd = Command::new(&prog);
    cmd.args(args).envs(ENV.iter().copied()).env("SM_PTY", exe());
    let (code, newline) = run(cmd, &mut *out).unwrap_or_else(|e| {
        let _ = writeln!(out, "{}: {e}", prog.to_string_lossy());
        (127, true)
    });
    if let Some(m) = exit {
        let _ = writeln!(out, "{}{}{code}", if newline { "" } else { "\r\n" }, m.to_string_lossy());
    }
    code
}

/// The exit code, and whether the output ended with a newline.
fn run(mut cmd: Command, out: &mut impl Write) -> io::Result<(i32, bool)> {
    let (master, slave) = crate::pty::open(COLS, ROWS)?;
    cmd.stdin(Stdio::null()).stdout(Stdio::from(slave.try_clone()?)).stderr(Stdio::from(slave));
    let mut child = cmd.spawn()?;
    // Our copies of the terminal's far end go here, so the end of the output shows.
    drop(cmd);
    let mut buf = vec![0u8; 32768];
    let mut newline = true;
    let mut ended: Option<(i32, Instant)> = None;
    loop {
        if ended.is_none()
            && let Some(st) = child.try_wait()?
        {
            use std::os::unix::process::ExitStatusExt;
            ended = Some((st.code().unwrap_or_else(|| 128 + st.signal().unwrap_or(0)), Instant::now()));
        }
        let mut p = libc::pollfd { fd: master.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut p, 1, 50) } > 0;
        let n = if ready { unsafe { libc::read(master.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } } else { 0 };
        if n > 0 {
            newline = buf[n as usize - 1] == b'\n';
            // A full disk must not stop the command: it runs on, unrecorded.
            let _ = out.write_all(&buf[..n as usize]);
        }
        if let Some((code, at)) = ended {
            // All read. Something it left running may hold the terminal: not waited for.
            if n <= 0 || at.elapsed() > Duration::from_secs(2) {
                return Ok((code, newline));
            }
        } else if ready && n <= 0 {
            // Nobody has the terminal open, but the command still runs.
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

// ---------- plain text ----------

/// Without terminal escapes (colours, cursor moves, titles).
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match it.peek() {
            Some('[') => {
                it.next();
                for d in it.by_ref() {
                    if ('@'..='~').contains(&d) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(d) = it.next() {
                    if d == '\x07' {
                        break;
                    }
                    if d == '\x1b' {
                        it.next_if_eq(&'\\');
                        break;
                    }
                }
            }
            Some('(' | ')') => {
                it.next();
                it.next();
            }
            Some('7' | '8' | '=' | '>' | 'M') => {
                it.next();
            }
            _ => {}
        }
    }
    out
}

/// The lines a terminal would be left with: no escapes, and of a line redrawn with \r
/// (progress) only what it ended as.
pub fn plain(text: &str) -> Vec<String> {
    strip_ansi(text).lines().map(|l| l.rsplit('\r').find(|s| !s.is_empty()).unwrap_or("").to_string()).collect()
}

/// Without what a line showed before it was erased and drawn again (a spinner that waits
/// for minutes redraws its line ten times a second); a terminal ends up the same.
fn settled(data: &[u8]) -> Vec<u8> {
    const ERASE: &[u8] = b"\r\x1b[K";
    let mut out = Vec::with_capacity(data.len().min(REPLAY as usize));
    for line in data.split_inclusive(|b| *b == b'\n') {
        let from = line.windows(ERASE.len()).rposition(|w| w == ERASE).unwrap_or(0);
        out.extend_from_slice(&line[from..]);
    }
    out
}

// ---------- following ----------

pub enum Input {
    /// A log file and the unit that writes it.
    File(PathBuf, String),
    /// Preview: the whole text so far, or None once the job is gone.
    Text(Box<dyn Fn() -> Option<String> + Send + Sync>),
}

pub struct Source {
    pub input: Input,
    /// How the log's first line and its last one (then the exit code) begin.
    pub title: &'static str,
    pub exit: &'static str,
}

/// Takes the title and exit lines out of the stream.
struct Marks {
    title: &'static [u8],
    exit: &'static [u8],
    first: bool,
    at_start: bool,
    /// The start of a line that may still turn out to be a mark.
    held: Vec<u8>,
}

impl Marks {
    fn new(src: &Source) -> Self {
        Marks { title: src.title.as_bytes(), exit: src.exit.as_bytes(), first: true, at_start: true, held: vec![] }
    }

    /// What to show of `data`, and the exit code if its line came.
    fn push(&mut self, data: &[u8]) -> (Vec<u8>, Option<String>) {
        let mut out = Vec::with_capacity(data.len());
        for &b in data {
            if !self.at_start && self.held.is_empty() {
                out.push(b);
                self.at_start = b == b'\n';
                continue;
            }
            self.at_start = false;
            self.held.push(b);
            let titled = self.first && self.held.starts_with(self.title);
            if titled || self.held.starts_with(self.exit) {
                if b == b'\n' {
                    let line = std::mem::take(&mut self.held);
                    if !titled {
                        return (out, Some(String::from_utf8_lossy(&line[self.exit.len()..]).trim().to_string()));
                    }
                    (self.first, self.at_start) = (false, true);
                }
            } else if !(self.exit.starts_with(&self.held) || self.first && self.title.starts_with(&self.held)) {
                out.append(&mut self.held);
                (self.first, self.at_start) = (false, b == b'\n');
            }
        }
        (out, None)
    }
}

/// New bytes of a log since `at`. `Gone`: it was replaced by another job's.
enum Read {
    New(Vec<u8>),
    Missing,
    Gone,
}

struct Reader {
    at: u64,
    inode: Option<u64>,
}

impl Reader {
    fn read(&mut self, input: &Input) -> Read {
        match input {
            Input::Text(f) => {
                let Some(t) = f() else { return Read::Gone };
                let new = t.as_bytes().get(self.at as usize..).unwrap_or_default().to_vec();
                self.at += new.len() as u64;
                Read::New(new)
            }
            Input::File(p, _) => {
                use std::io::{Read as _, Seek, SeekFrom};
                use std::os::unix::fs::MetadataExt;
                let Ok(mut f) = std::fs::File::open(p) else { return if self.inode.is_some() { Read::Gone } else { Read::Missing } };
                let Ok(m) = f.metadata() else { return Read::Missing };
                let first = self.inode.is_none();
                if *self.inode.get_or_insert(m.ino()) != m.ino() || m.len() < self.at {
                    return Read::Gone;
                }
                if first {
                    self.at = m.len().saturating_sub(REPLAY_READ);
                }
                let mut b = vec![];
                if f.seek(SeekFrom::Start(self.at)).is_err() || f.take(if first { REPLAY_READ } else { REPLAY }).read_to_end(&mut b).is_err() {
                    return Read::New(vec![]);
                }
                let mut cut = first && self.at > 0;
                self.at += b.len() as u64;
                if first {
                    b = settled(&b);
                    let over = b.len().saturating_sub(REPLAY as usize);
                    cut |= over > 0;
                    b.drain(..over);
                }
                // Cut short: from the start of a line.
                let skip = if cut { b.iter().position(|c| *c == b'\n').map_or(0, |i| i + 1) } else { 0 };
                b.drain(..skip);
                Read::New(b)
            }
        }
    }
}

/// Send a job's output, from its start and then as it comes, until the job ends or the
/// page goes away. The last frame is its exit code ("" when it stopped without one).
pub async fn follow(mut conn: Conn<UnixStream>, src: Source) -> Result<()> {
    let mut marks = Marks::new(&src);
    let mut r = Reader { at: 0, inode: None };
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let (mut gone, mut checked) = (0, Instant::now());
    loop {
        tokio::select! {
            // Nothing the page sends matters here; None: it went away.
            f = framing::recv_raw(&mut conn) => if f?.is_none() { return Ok(()) },
            _ = tick.tick() => {
                let read = r.read(&src.input);
                if matches!(read, Read::Gone) {
                    break;
                }
                if let Read::New(data) = read && !data.is_empty() {
                    let (out, exit) = marks.push(&data);
                    if !out.is_empty() {
                        framing::send_raw(&mut conn, EXEC_DATA, &out).await?;
                    }
                    if let Some(code) = exit {
                        return framing::send_raw(&mut conn, EXEC_EXIT, code.as_bytes()).await;
                    }
                    (gone, checked) = (0, Instant::now());
                } else if let Input::File(_, unit) = &src.input && checked.elapsed() > Duration::from_secs(1) {
                    checked = Instant::now();
                    match crate::software::unit_state(unit).await {
                        Some(false) => gone += 1,
                        Some(true) => gone = 0,
                        None => {}
                    }
                    if gone >= GONE_CHECKS {
                        break;
                    }
                }
            }
        }
    }
    if !marks.held.is_empty() {
        framing::send_raw(&mut conn, EXEC_DATA, &marks.held).await?;
    }
    framing::send_raw(&mut conn, EXEC_EXIT, b"").await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> (String, i32, bool) {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", script]).envs(ENV.iter().copied());
        let mut out = vec![];
        let (code, nl) = run(c, &mut out).unwrap();
        (String::from_utf8_lossy(&out).into_owned(), code, nl)
    }

    #[test]
    fn runs_in_a_terminal_nobody_types_in() {
        let (out, code, nl) = sh("[ -t 1 ] && [ -t 2 ] && echo tty; [ -t 0 ] || echo no input; read x || echo eof; stty size <&1; exit 3");
        assert_eq!(plain(&out), ["tty", "no input", "eof", "34 110"]);
        assert_eq!((code, nl), (3, true));
        let (out, code, nl) = sh("printf 'half a line'; echo more >&2; printf end");
        assert_eq!((out.as_str(), code, nl), ("half a linemore\r\nend", 0, false));
        assert_eq!(sh("kill -9 $$").1, 137);
        // Lots of output, all of it; and something left behind isn't waited for.
        assert_eq!(plain(&sh("i=0; while [ $i -lt 20000 ]; do echo line $i; i=$((i+1)); done").0).len(), 20000);
        let t = Instant::now();
        assert_eq!(sh("sleep 30 & echo done").1, 0);
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn plain_text() {
        assert_eq!(plain("\x1b[38;2;1;2;3m==>\x1b[0m Hi\r\n\x1b]0;title\x07a\r\n10%\r50%\r100%\r\n\r|\r/\r\x1b[Kdone\x1b[?25h\n"), ["==> Hi", "a", "100%", "done"]);
        assert_eq!(strip_ansi("\x1b]8;;http://x\x1b\\link\x1b(B\x1b7!"), "link!");
    }

    fn marks() -> Marks {
        Marks::new(&Source { input: Input::Text(Box::new(|| None)), title: "## ", exit: "__sm_exit=" })
    }

    #[test]
    fn marks_stay_out() {
        let log = b"## A title\n\x1b[1m$ cmd\x1b[0m\r\n__sm\r\n## not a title\r\n10%\r20%\r\n__sm_exit=7\n";
        let want = "\x1b[1m$ cmd\x1b[0m\r\n__sm\r\n## not a title\r\n10%\r20%\r\n";
        let (out, exit) = marks().push(log);
        assert_eq!((String::from_utf8_lossy(&out).as_ref(), exit.as_deref()), (want, Some("7")));
        // The same in any pieces.
        for n in [1, 2, 3, 7] {
            let mut m = marks();
            let (mut all, mut code) = (vec![], None);
            for c in log.chunks(n) {
                let (o, e) = m.push(c);
                all.extend(o);
                code = code.or(e);
            }
            assert_eq!((String::from_utf8_lossy(&all).as_ref(), code.as_deref()), (want, Some("7")));
        }
    }

    #[test]
    fn reads_a_growing_log() {
        let p = std::env::temp_dir().join(format!("sm-joblog-{}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let src = Input::File(p.clone(), String::new());
        let mut r = Reader { at: 0, inode: None };
        assert!(matches!(r.read(&src), Read::Missing));
        std::fs::write(&p, "one\n").unwrap();
        assert!(matches!(r.read(&src), Read::New(b) if b == b"one\n"));
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"two").unwrap();
        assert!(matches!(r.read(&src), Read::New(b) if b == b"two"));
        assert!(matches!(r.read(&src), Read::New(b) if b.is_empty()));
        // Another job's log in its place.
        std::fs::write(&p, "x").unwrap();
        assert!(matches!(r.read(&src), Read::Gone));
        // A long one starts near its end, at a line.
        std::fs::write(&p, "0123456789\n".repeat(200_000)).unwrap();
        let mut r = Reader { at: 0, inode: None };
        let Read::New(b) = r.read(&src) else { panic!() };
        assert!(b.starts_with(b"0123456789\n") && b.len() <= REPLAY as usize && b.len() > REPLAY as usize - 20);
        // A spinner that waited for hours: the steps before it are still there.
        let frames: String = (0..100_000).map(|i| format!("\r\x1b[K\x1b[36m⠋\x1b[0m Waiting for a gap {i}s")).collect();
        std::fs::write(&p, format!("## Safe restart\n==> restart safe\r\n✔ Read the slots\r\n\x1b[?25l{frames}")).unwrap();
        assert!(std::fs::metadata(&p).unwrap().len() > 2 * REPLAY);
        let mut r = Reader { at: 0, inode: None };
        let Read::New(b) = r.read(&src) else { panic!() };
        assert_eq!(plain(&String::from_utf8(b).unwrap()), ["## Safe restart", "==> restart safe", "✔ Read the slots", "⠋ Waiting for a gap 99999s"]);
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"\r\x1b[Kdone\n").unwrap();
        assert!(matches!(r.read(&src), Read::New(b) if b == b"\r\x1b[Kdone\n"));
        std::fs::remove_file(&p).unwrap();
    }
}
