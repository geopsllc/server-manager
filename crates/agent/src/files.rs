//! The file manager: listing, delete, attributes, background copy/move jobs and
//! upload/download streams. Runs as root, so paths are absolute and normalized
//! (no `.`/`..`), and the system's top-level folders can't be removed. New
//! files and copies take the owner and group of the folder they land in, so a
//! copy into a share stays usable over SMB; moves keep their owner.
//!
//! In mock mode everything happens inside a sandbox folder of sample files, so
//! the real code runs (only ownership changes are skipped).

use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use proto::{FsChoice, FsConflict, FsEntry, FsInfo, FsJob, FsJobAction, FsListing, FsOp, FsPlace};
use tracing::warn;

use crate::copy;

const MAX_ENTRIES: usize = 30_000;
/// Top-level folders that must never be deleted, moved or renamed.
const SYSTEM: &[&str] = &["/", "/bin", "/boot", "/dev", "/etc", "/home", "/lib", "/lib32", "/lib64", "/opt", "/proc", "/root", "/run", "/sbin", "/srv", "/sys", "/tmp", "/usr", "/var", "/mnt", "/media", "/snap"];
const FSTYPES: &[&str] = &["ext2", "ext3", "ext4", "xfs", "btrfs", "zfs", "f2fs", "vfat", "exfat", "ntfs", "ntfs3", "fuseblk", "cifs", "smb3", "nfs", "nfs4"];

pub struct State {
    root: PathBuf,
    pub mock: bool,
    jobs: Mutex<Vec<Arc<Job>>>,
    next_id: Mutex<u64>,
    store: Option<PathBuf>,
    /// Transfers take turns: ids in arrival order, the first one runs.
    queue: Mutex<Vec<u64>>,
    turn: Condvar,
}

// ---------- paths ----------

/// "/a//b/" → "/a/b"; refuses relative paths and `.`/`..` components.
pub fn clean(p: &str) -> Result<String> {
    if !p.starts_with('/') || p.contains('\0') || p.len() > 4000 {
        bail!("invalid path");
    }
    let parts: Vec<&str> = p.split('/').filter(|c| !c.is_empty()).collect();
    if parts.iter().any(|c| *c == "." || *c == "..") {
        bail!("invalid path");
    }
    Ok(format!("/{}", parts.join("/")))
}

pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 255 && n != "." && n != ".." && !n.contains('/') && !n.contains('\0')
}

fn parent(v: &str) -> &str {
    match v.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &v[..i],
    }
}

fn base(v: &str) -> &str {
    v.rsplit('/').next().unwrap_or("")
}

fn join(dir: &str, name: &str) -> String {
    if dir == "/" { format!("/{name}") } else { format!("{dir}/{name}") }
}

/// `child` is `dir` or somewhere inside it.
fn within(child: &str, dir: &str) -> bool {
    dir == "/" || child == dir || child.starts_with(&format!("{dir}/"))
}

/// Writing at `v` could change how the system runs, or let a stolen session make itself
/// root (e.g. ~/.ssh/authorized_keys), so it needs a fresh password: the top level, system
/// folders, and dot-files/folders anywhere. Plain data (homes, /mnt, /media, /srv, /tmp and
/// other top-level data folders such as /data) doesn't.
pub fn write_sensitive(v: &str) -> bool {
    const DATA: &[&str] = &["home", "mnt", "media", "srv", "tmp"];
    let parts: Vec<&str> = v.split('/').filter(|c| !c.is_empty()).collect();
    let Some(top) = parts.first() else { return true };
    parts.len() == 1
        || (!DATA.contains(top) && SYSTEM.contains(&format!("/{top}").as_str()))
        || parts.iter().any(|c| c.starts_with('.'))
}

/// Reading `v` exposes secrets (password hashes, private keys, TLS keys). `recursive`: `v`
/// is a folder whose contents get read too (zip, copy), so folders holding those count.
pub fn read_sensitive(v: &str, recursive: bool) -> bool {
    const SECRET: &[&str] = &[
        "/root", "/etc/shadow", "/etc/shadow-", "/etc/gshadow", "/etc/gshadow-", "/etc/sudoers", "/etc/sudoers.d",
        "/etc/ssh", "/etc/ssl/private", "/etc/server-manager", "/var/lib/samba/private", "/var/lib/server-manager",
    ];
    let parts: Vec<&str> = v.split('/').filter(|c| !c.is_empty()).collect();
    SECRET.iter().any(|s| within(v, s) || (recursive && within(s, v)))
        || parts.iter().any(|c| [".ssh", ".gnupg"].contains(c))
        || (recursive && parts.first() == Some(&"home") && parts.len() <= 2)
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------- names ----------

pub struct Names {
    users: HashMap<u32, String>,
    groups: HashMap<u32, String>,
    mock: bool,
}

fn id_file(path: &str) -> HashMap<u32, String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            Some((f.get(2)?.parse().ok()?, f.first()?.to_string()))
        })
        .collect()
}

impl Names {
    pub fn load(mock: bool) -> Self {
        Names { users: id_file("/etc/passwd"), groups: id_file("/etc/group"), mock }
    }
    fn user(&self, id: u32) -> String {
        self.users.get(&id).cloned().unwrap_or_else(|| if self.mock { "admin".into() } else { id.to_string() })
    }
    fn group(&self, id: u32) -> String {
        self.groups.get(&id).cloned().unwrap_or_else(|| if self.mock { "users".into() } else { id.to_string() })
    }
    fn uid(&self, name: &str) -> Result<u32> {
        name.parse().ok().or_else(|| self.users.iter().find(|(_, n)| *n == name).map(|(i, _)| *i)).with_context(|| format!("no user called {name}"))
    }
    fn gid(&self, name: &str) -> Result<u32> {
        name.parse().ok().or_else(|| self.groups.iter().find(|(_, n)| *n == name).map(|(i, _)| *i)).with_context(|| format!("no group called {name}"))
    }
}

// ---------- mounts ----------

#[derive(Debug, Clone)]
pub struct Mount {
    pub point: String,
    pub fstype: String,
    pub source: String,
}

fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push(u8::from_str_radix(&s[i + 1..i + 4], 8).unwrap_or(b'?'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Real data filesystems from /proc/self/mountinfo (no /boot, snaps or Docker layers).
pub fn parse_mountinfo(text: &str) -> Vec<Mount> {
    let mut out: Vec<Mount> = vec![];
    for l in text.lines() {
        let Some((a, b)) = l.split_once(" - ") else { continue };
        let a: Vec<&str> = a.split(' ').collect();
        let b: Vec<&str> = b.split(' ').collect();
        let (Some(point), Some(fstype), Some(source)) = (a.get(4), b.first(), b.get(1)) else { continue };
        let point = unescape_mount(point);
        if !FSTYPES.contains(fstype) || ["/boot", "/snap", "/var/lib/docker", "/var/snap", "/run", "/proc", "/sys", "/dev"].iter().any(|x| within(&point, x)) {
            continue;
        }
        out.retain(|m| m.point != point);
        out.push(Mount { point, fstype: fstype.to_string(), source: source.to_string() });
    }
    out
}

#[cfg(target_os = "linux")]
fn space(p: &Path) -> (u64, u64) {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else { return (0, 0) };
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return (0, 0);
    }
    (s.f_blocks as u64 * s.f_frsize as u64, s.f_bavail as u64 * s.f_frsize as u64)
}

#[cfg(not(target_os = "linux"))]
fn space(_: &Path) -> (u64, u64) {
    (0, 0)
}

// ---------- names for copies ----------

fn split_ext(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// A free name next to `taken`: "name 2.ext" (keep both) or "name copy.ext" (duplicate).
fn free_name(taken: &Path, is_dir: bool, copy: bool) -> PathBuf {
    let dir = taken.parent().unwrap_or(Path::new("/"));
    let name = taken.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, ext) = split_ext(&name, is_dir);
    for n in 1u32.. {
        let c = match (copy, n) {
            (true, 1) => format!("{stem} copy{ext}"),
            (true, n) => format!("{stem} copy {n}{ext}"),
            (false, 1) => continue,
            (false, n) => format!("{stem} {n}{ext}"),
        };
        let p = dir.join(c);
        if fs::symlink_metadata(&p).is_err() {
            return p;
        }
    }
    unreachable!()
}

// ---------- state ----------

impl State {
    pub fn new(mock: bool, state_dir: Option<&Path>) -> Self {
        let root = if mock {
            let r = std::env::temp_dir().join("server-manager-mock-files");
            if !r.exists() {
                if let Err(e) = crate::mock_files::seed(&r) {
                    warn!("couldn't create the mock files: {e:#}");
                }
            }
            r
        } else {
            PathBuf::from("/")
        };
        let st = State { root, mock, jobs: Mutex::default(), next_id: Mutex::new(1), store: state_dir.map(|d| d.join("file-jobs.json")), queue: Mutex::default(), turn: Condvar::new() };
        st.load_jobs();
        st
    }

    pub fn real(&self, v: &str) -> Result<PathBuf> {
        let c = clean(v)?;
        Ok(if self.mock { self.root.join(c.trim_start_matches('/')) } else { PathBuf::from(c) })
    }

    fn virt(&self, r: &Path) -> String {
        if self.mock {
            let rest = r.strip_prefix(&self.root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            format!("/{rest}")
        } else {
            r.to_string_lossy().into_owned()
        }
    }

    pub fn mounts(&self) -> Vec<Mount> {
        if self.mock {
            return [("/", "ext4", "/dev/sda2"), ("/tank", "ext4", "/dev/md0"), ("/fast", "xfs", "/dev/md1")]
                .iter()
                .map(|(p, t, s)| Mount { point: p.to_string(), fstype: t.to_string(), source: s.to_string() })
                .collect();
        }
        parse_mountinfo(&fs::read_to_string("/proc/self/mountinfo").unwrap_or_default())
    }

    fn mount_of(&self, v: &str) -> String {
        self.mounts().into_iter().map(|m| m.point).filter(|p| within(v, p)).max_by_key(|p| p.len()).unwrap_or_else(|| "/".into())
    }

    /// Refuse the system's top-level folders and mount points.
    fn guard(&self, v: &str) -> Result<()> {
        if SYSTEM.contains(&v) || self.mounts().iter().any(|m| m.point == v) {
            bail!("{v} is a system folder or a mount point and can't be changed here");
        }
        Ok(())
    }

    fn quiet_chown(&self, p: &Path, uid: u32, gid: u32) {
        if self.mock {
            return;
        }
        if let Err(e) = std::os::unix::fs::lchown(p, Some(uid), Some(gid)) {
            warn!("chown {}: {e}", p.display());
        }
    }

    fn entry(&self, names: &Names, name: String, p: &Path) -> Option<FsEntry> {
        let m = fs::symlink_metadata(p).ok()?;
        let ft = m.file_type();
        let mut e = FsEntry { name, size: 0, mtime: m.mtime(), mode: m.mode() & 0o7777, user: names.user(m.uid()), group: names.group(m.gid()), ..Default::default() };
        if ft.is_symlink() {
            e.kind = "link".into();
            e.target = fs::read_link(p).map(|t| t.display().to_string()).unwrap_or_default();
            if let Ok(t) = fs::metadata(p) {
                e.target_dir = t.is_dir();
                if t.is_file() {
                    e.size = t.len();
                }
            }
        } else if ft.is_dir() {
            e.kind = "dir".into();
        } else if ft.is_file() {
            e.kind = "file".into();
            e.size = m.len();
        } else {
            e.kind = "other".into();
        }
        Some(e)
    }

    // ---------- reading ----------

    pub fn places(&self, home: Option<String>, shares: Vec<(String, String, &'static str)>) -> Vec<FsPlace> {
        let mut out = vec![];
        if let Some(h) = home.filter(|h| self.real(h).map(|r| r.is_dir()).unwrap_or(false)) {
            out.push(FsPlace { kind: "home".into(), name: "Home".into(), detail: h.clone(), path: h, ..Default::default() });
        }
        let mounts = self.mounts();
        for m in &mounts {
            let (total, free) = if self.mock { (16 << 40, 9 << 40) } else { space(Path::new(&m.point)) };
            let name = if m.point == "/" { "System".into() } else { base(&m.point).to_string() };
            out.push(FsPlace { kind: "mount".into(), name, path: m.point.clone(), detail: format!("{} · {}", m.source, m.fstype), total, free });
        }
        for (name, path, what) in shares {
            if clean(&path).is_ok() {
                out.push(FsPlace { kind: "share".into(), name, path, detail: what.into(), ..Default::default() });
            }
        }
        out
    }

    pub fn list(&self, v: &str) -> Result<FsListing> {
        let v = clean(v)?;
        let real = self.real(&v)?;
        let rd = fs::read_dir(&real).with_context(|| format!("can't open {v}"))?;
        let names = Names::load(self.mock);
        let mut entries = vec![];
        let mut truncated = 0u32;
        for e in rd.flatten() {
            if entries.len() >= MAX_ENTRIES {
                truncated += 1;
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(en) = self.entry(&names, name, &e.path()) {
                entries.push(en);
            }
        }
        Ok(FsListing { mount: self.mount_of(&v), path: v, entries, truncated })
    }

    pub fn stat(&self, v: &str) -> Result<FsInfo> {
        let v = clean(v)?;
        let real = self.real(&v)?;
        let names = Names::load(self.mock);
        let entry = self.entry(&names, if v == "/" { "/".into() } else { base(&v).to_string() }, &real).with_context(|| format!("{v} doesn't exist"))?;
        let m = fs::symlink_metadata(&real)?;
        let mut info = FsInfo { path: v.clone(), uid: m.uid(), gid: m.gid(), mount: self.mount_of(&v), ..Default::default() };
        if m.is_dir() {
            let dev = m.dev();
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut stack = vec![real];
            while let Some(d) = stack.pop() {
                if Instant::now() > deadline {
                    info.partial = true;
                    break;
                }
                for e in fs::read_dir(&d).into_iter().flatten().flatten() {
                    let Ok(em) = e.metadata() else { continue };
                    if em.is_dir() {
                        info.dirs += 1;
                        if em.dev() == dev {
                            stack.push(e.path());
                        }
                    } else {
                        info.files += 1;
                        info.total += em.len();
                    }
                }
            }
        } else {
            info.files = 1;
            info.total = entry.size;
        }
        info.entry = entry;
        Ok(info)
    }

    // ---------- changes ----------

    fn inherit(&self, p: &Path) {
        if let Some(pm) = p.parent().and_then(|d| fs::metadata(d).ok()) {
            self.quiet_chown(p, pm.uid(), pm.gid());
        }
    }

    pub fn mkdir(&self, v: &str) -> Result<String> {
        let v = clean(v)?;
        if !valid_name(base(&v)) {
            bail!("invalid folder name");
        }
        let real = self.real(&v)?;
        fs::create_dir(&real).with_context(|| format!("couldn't create {v}"))?;
        self.inherit(&real);
        Ok(format!("Created {}", base(&v)))
    }

    pub fn new_file(&self, v: &str) -> Result<String> {
        let v = clean(v)?;
        if !valid_name(base(&v)) {
            bail!("invalid file name");
        }
        let real = self.real(&v)?;
        fs::OpenOptions::new().write(true).create_new(true).open(&real).with_context(|| format!("couldn't create {v}"))?;
        self.inherit(&real);
        Ok(format!("Created {}", base(&v)))
    }

    pub fn rename(&self, v: &str, name: &str) -> Result<String> {
        let v = clean(v)?;
        self.guard(&v)?;
        if !valid_name(name) {
            bail!("names can't be empty or contain /");
        }
        let to = join(parent(&v), name);
        let (from_r, to_r) = (self.real(&v)?, self.real(&to)?);
        // A change of case only is fine on case-insensitive filesystems too.
        if fs::symlink_metadata(&to_r).is_ok() && !to.eq_ignore_ascii_case(&v) {
            bail!("{name} already exists here");
        }
        fs::rename(&from_r, &to_r).with_context(|| format!("couldn't rename {}", base(&v)))?;
        Ok(format!("Renamed to {name}"))
    }

    pub fn delete(&self, paths: &[String]) -> Result<String> {
        let mut n = 0;
        for p in paths {
            let v = clean(p)?;
            self.guard(&v)?;
            let r = self.real(&v)?;
            let m = fs::symlink_metadata(&r).with_context(|| format!("{v} doesn't exist"))?;
            if m.is_dir() { fs::remove_dir_all(&r) } else { fs::remove_file(&r) }.with_context(|| format!("couldn't delete {}", base(&v)))?;
            n += 1;
        }
        Ok(if n == 1 { format!("Deleted {}", base(&paths[0])) } else { format!("Deleted {n} items") })
    }

    pub fn set_attrs(&self, paths: &[String], owner: Option<&str>, group: Option<&str>, mode: Option<u32>, recursive: bool) -> Result<String> {
        let names = Names::load(self.mock);
        let uid = owner.map(|o| names.uid(o)).transpose()?;
        let gid = group.map(|g| names.gid(g)).transpose()?;
        if let Some(m) = mode {
            if m > 0o7777 {
                bail!("invalid permissions");
            }
        }
        let mut count = 0u64;
        let mut apply = |p: &Path, top: bool| -> Result<()> {
            let m = fs::symlink_metadata(p)?;
            if (uid.is_some() || gid.is_some()) && !self.mock {
                std::os::unix::fs::lchown(p, uid, gid).with_context(|| format!("couldn't change the owner of {}", p.display()))?;
            }
            if let Some(mode) = mode.filter(|_| !m.file_type().is_symlink()) {
                // Inside a folder, files keep execute bits only where they had them.
                let new = if top || m.is_dir() { mode } else { (mode & 0o7666) | (m.mode() & mode & 0o111) };
                fs::set_permissions(p, fs::Permissions::from_mode(new))?;
            }
            count += 1;
            Ok(())
        };
        for p in paths {
            let v = clean(p)?;
            if SYSTEM.contains(&v.as_str()) && recursive {
                bail!("won't change everything inside {v}");
            }
            let r = self.real(&v)?;
            apply(&r, true)?;
            if recursive && fs::symlink_metadata(&r)?.is_dir() {
                let mut stack = vec![r];
                while let Some(d) = stack.pop() {
                    for e in fs::read_dir(&d)?.flatten() {
                        let p = e.path();
                        if e.file_type().map(|f| f.is_dir()).unwrap_or(false) {
                            stack.push(p.clone());
                        }
                        apply(&p, false)?;
                    }
                }
            }
        }
        Ok(format!("Updated {count} item{}", if count == 1 { "" } else { "s" }))
    }

    /// Bytes already received of an interrupted upload.
    pub fn partial(&self, dir: &str, name: &str) -> Result<u64> {
        if !valid_name(name) {
            bail!("invalid file name");
        }
        Ok(fs::metadata(self.real(dir)?.join(format!(".{name}.smpart"))).map(|m| m.len()).unwrap_or(0))
    }

    /// Where an upload goes: (part file, final file) after checks.
    pub fn upload_target(&self, dir: &str, name: &str, offset: u64, replace: bool) -> Result<(PathBuf, PathBuf)> {
        let dir = clean(dir)?;
        if !valid_name(name) {
            bail!("invalid file name");
        }
        let d = self.real(&dir)?;
        if !d.is_dir() {
            bail!("{dir} isn't a folder");
        }
        let fin = d.join(name);
        if let Ok(m) = fs::symlink_metadata(&fin) {
            if !replace || m.is_dir() {
                bail!("{name} already exists in {dir}");
            }
        }
        let part = d.join(format!(".{name}.smpart"));
        let have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if offset > 0 && have != offset {
            bail!("the unfinished upload of {name} changed; start it again");
        }
        Ok((part, fin))
    }

    /// After an upload: group-writable if the folder is, owner and group from the folder.
    pub fn finish_upload(&self, part: &Path, fin: &Path) -> Result<()> {
        let dm = fs::metadata(fin.parent().context("no folder")?)?;
        let mode = if dm.mode() & 0o020 != 0 { 0o664 } else { 0o644 };
        fs::set_permissions(part, fs::Permissions::from_mode(mode))?;
        self.quiet_chown(part, dm.uid(), dm.gid());
        fs::rename(part, fin)?;
        Ok(())
    }

    // ---------- jobs ----------

    fn load_jobs(&self) {
        let Some(store) = &self.store else { return };
        let Ok(text) = fs::read_to_string(store) else { return };
        let saved: Vec<FsJob> = serde_json::from_str(&text).unwrap_or_default();
        let mut jobs = self.jobs.lock().unwrap();
        let mut next = self.next_id.lock().unwrap();
        for mut j in saved {
            *next = (*next).max(j.id + 1);
            j.state = "interrupted".into();
            j.conflict = None;
            jobs.push(Arc::new(Job::new(j)));
        }
    }

    fn save_jobs(&self) {
        let Some(store) = &self.store else { return };
        let open: Vec<FsJob> = self.jobs.lock().unwrap().iter().map(|j| j.info.lock().unwrap().clone()).filter(|j| !finished(&j.state)).collect();
        if let Err(e) = fs::write(store, serde_json::to_vec(&open).unwrap_or_default()) {
            warn!("couldn't save file jobs: {e}");
        }
    }

    pub fn jobs(&self) -> Vec<FsJob> {
        let mut jobs = self.jobs.lock().unwrap();
        // Finished jobs go away by themselves after an hour.
        jobs.retain(|j| {
            let i = j.info.lock().unwrap();
            !(finished(&i.state) && i.finished > 0 && now() - i.finished > 3600)
        });
        jobs.iter().map(|j| j.info.lock().unwrap().clone()).collect()
    }

    fn job(&self, id: u64) -> Result<Arc<Job>> {
        self.jobs.lock().unwrap().iter().find(|j| j.info.lock().unwrap().id == id).cloned().context("that transfer is gone")
    }

    pub fn transfer(self: &'static Self, op: FsOp, sources: Vec<String>, dest: String, skip_identical: bool) -> Result<u64> {
        let dest = clean(&dest)?;
        if sources.is_empty() {
            bail!("nothing to transfer");
        }
        let sources = sources.iter().map(|s| clean(s)).collect::<Result<Vec<_>>>()?;
        for s in &sources {
            if op == FsOp::Move {
                self.guard(s)?;
            }
            if within(&dest, s) && s != "/" {
                bail!("can't put {} inside itself", base(s));
            }
        }
        if !self.real(&dest)?.is_dir() {
            bail!("{dest} isn't a folder");
        }
        let id = {
            let mut n = self.next_id.lock().unwrap();
            *n += 1;
            *n - 1
        };
        let info = FsJob {
            id,
            op,
            sources,
            dest,
            skip_identical,
            state: "planning".into(),
            total_bytes: 0,
            done_bytes: 0,
            total_files: 0,
            done_files: 0,
            skipped: 0,
            current: String::new(),
            current_top: String::new(),
            top_done: 0,
            top_total: 0,
            errors: vec![],
            conflict: None,
            started: now(),
            finished: 0,
        };
        let job = Arc::new(Job::new(info));
        self.jobs.lock().unwrap().push(job.clone());
        self.save_jobs();
        self.spawn(job, false);
        Ok(id)
    }

    fn spawn(&'static self, job: Arc<Job>, resumed: bool) {
        job.cancel.store(false, Ordering::SeqCst);
        job.pause.store(false, Ordering::SeqCst);
        std::thread::spawn(move || {
            let id = job.info.lock().unwrap().id;
            // A move within one filesystem is only renames: instant, so it doesn't wait.
            let queued = !self.renames_only(&job);
            if queued && !self.wait_turn(&job, id) {
                self.save_jobs();
                return;
            }
            Worker::run(self, &job, resumed);
            if queued {
                self.queue.lock().unwrap().retain(|&q| q != id);
                self.turn.notify_all();
            }
            self.save_jobs();
        });
    }

    fn renames_only(&self, job: &Job) -> bool {
        let i = job.info.lock().unwrap();
        if i.op != FsOp::Move {
            return false;
        }
        let dev = |v: &str| self.real(v).ok().and_then(|r| fs::symlink_metadata(r).ok()).map(|m| m.dev());
        let Some(d) = dev(&i.dest) else { return false };
        i.sources.iter().all(|s| dev(s) == Some(d))
    }

    /// Joins the queue and blocks until this job is first. False if it was stopped while waiting.
    fn wait_turn(&self, job: &Job, id: u64) -> bool {
        let mut q = self.queue.lock().unwrap();
        q.push(id);
        loop {
            if job.cancel.load(Ordering::SeqCst) {
                q.retain(|&x| x != id);
                drop(q);
                self.turn.notify_all();
                let mut i = job.info.lock().unwrap();
                i.state = "stopped".into();
                i.finished = now();
                return false;
            }
            let mut i = job.info.lock().unwrap();
            if q.first() == Some(&id) {
                if i.state == "queued" {
                    i.state = "planning".into();
                }
                return true;
            }
            if i.state == "planning" {
                i.state = "queued".into();
            }
            drop(i);
            q = self.turn.wait_timeout(q, Duration::from_millis(300)).unwrap().0;
        }
    }

    pub fn control(&'static self, id: u64, action: FsJobAction) -> Result<()> {
        let job = self.job(id)?;
        let state = job.info.lock().unwrap().state.clone();
        match action {
            FsJobAction::Pause if state == "running" || state == "planning" => {
                job.pause.store(true, Ordering::SeqCst);
                job.info.lock().unwrap().state = "paused".into();
            }
            FsJobAction::Resume if state == "paused" => {
                job.pause.store(false, Ordering::SeqCst);
                job.info.lock().unwrap().state = "running".into();
            }
            FsJobAction::Resume if state == "interrupted" || state == "failed" => {
                {
                    let mut i = job.info.lock().unwrap();
                    i.state = "planning".into();
                    i.errors.clear();
                    i.finished = 0;
                }
                self.spawn(job, true);
            }
            FsJobAction::Cancel if !finished(&state) => {
                job.cancel.store(true, Ordering::SeqCst);
                job.wake.notify_all();
                self.turn.notify_all();
                if state == "interrupted" {
                    let mut i = job.info.lock().unwrap();
                    i.state = "stopped".into();
                    i.finished = now();
                }
                self.save_jobs();
            }
            FsJobAction::Dismiss if finished(&state) || state == "interrupted" => {
                self.jobs.lock().unwrap().retain(|j| !Arc::ptr_eq(j, &job));
                self.save_jobs();
            }
            _ => bail!("can't {action:?} a transfer that is {state}"),
        }
        Ok(())
    }

    pub fn resolve(&self, id: u64, choice: FsChoice, apply_all: bool) -> Result<()> {
        let job = self.job(id)?;
        if job.info.lock().unwrap().conflict.is_none() {
            bail!("that transfer isn't waiting for an answer");
        }
        *job.answer.lock().unwrap() = Some((choice, apply_all));
        job.wake.notify_all();
        Ok(())
    }
}

fn finished(state: &str) -> bool {
    matches!(state, "done" | "stopped" | "failed")
}

pub struct Job {
    info: Mutex<FsJob>,
    pause: AtomicBool,
    cancel: AtomicBool,
    answer: Mutex<Option<(FsChoice, bool)>>,
    wake: Condvar,
}

impl Job {
    fn new(info: FsJob) -> Self {
        Job { info: Mutex::new(info), pause: AtomicBool::new(false), cancel: AtomicBool::new(false), answer: Mutex::new(None), wake: Condvar::new() }
    }
}

/// The user stopped the job.
struct Stopped;

struct Worker<'a> {
    st: &'a State,
    job: &'a Job,
    op: FsOp,
    skip_identical: bool,
    resumed: bool,
    sticky_file: Option<FsChoice>,
    sticky_dir: Option<FsChoice>,
}

/// Total bytes and files under `p` (not following links).
fn tree_size(p: &Path) -> (u64, u64) {
    let Ok(m) = fs::symlink_metadata(p) else { return (0, 0) };
    if !m.is_dir() {
        return (if m.is_file() { m.len() } else { 0 }, 1);
    }
    let (mut b, mut f) = (0, 0);
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(em) = e.metadata() else { continue };
            if em.is_dir() {
                stack.push(e.path());
            } else {
                f += 1;
                if em.is_file() {
                    b += em.len();
                }
            }
        }
    }
    (b, f)
}

impl<'a> Worker<'a> {
    fn run(st: &'a State, job: &'a Job, resumed: bool) {
        let (op, sources, dest, skip_identical) = {
            let i = job.info.lock().unwrap();
            (i.op, i.sources.clone(), i.dest.clone(), i.skip_identical)
        };
        let mut w = Worker { st, job, op, skip_identical, resumed, sticky_file: None, sticky_dir: None };
        let (mut tb, mut tf) = (0, 0);
        for s in &sources {
            if let Ok(r) = st.real(s) {
                let (b, f) = tree_size(&r);
                tb += b;
                tf += f;
            }
        }
        w.update(|i| {
            i.total_bytes = tb;
            i.total_files = tf;
            i.done_bytes = 0;
            i.done_files = 0;
            i.skipped = 0;
            if i.state == "planning" {
                i.state = "running".into();
            }
        });
        let stopped = w.all(&sources, &dest).is_err();
        w.update(|i| {
            i.state = if stopped { "stopped" } else if i.errors.is_empty() || i.done_files > 0 { "done" } else { "failed" }.into();
            i.current.clear();
            i.conflict = None;
            i.finished = now();
        });
    }

    fn all(&mut self, sources: &[String], dest: &str) -> Result<(), Stopped> {
        let dest_r = match self.st.real(dest) {
            Ok(d) => d,
            Err(e) => {
                self.fail(dest, e);
                return Ok(());
            }
        };
        for s in sources {
            let Ok(src) = self.st.real(s) else { continue };
            if fs::symlink_metadata(&src).is_err() {
                // Already moved on an earlier run, or deleted meanwhile.
                if !self.resumed {
                    self.fail(s, anyhow::anyhow!("no longer exists"));
                }
                continue;
            }
            let (size, _) = tree_size(&src);
            let mut dst = dest_r.join(base(s));
            if parent(s) == dest {
                if self.op == FsOp::Move {
                    self.add_skip(&src);
                    continue;
                }
                // Copy into its own folder: a duplicate, like Finder.
                dst = free_name(&src, src.is_dir(), true);
            }
            let top = self.st.virt(&dst);
            self.update(|i| {
                i.current_top = top;
                i.top_total = size;
                i.top_done = 0;
            });
            self.item(&src, dst)?;
        }
        Ok(())
    }

    fn update(&self, f: impl FnOnce(&mut FsJob)) {
        f(&mut self.job.info.lock().unwrap());
    }

    fn fail(&self, what: impl AsRef<str>, e: anyhow::Error) {
        let msg = format!("{}: {e:#}", what.as_ref());
        warn!("file transfer: {msg}");
        self.update(|i| {
            if i.errors.len() < 100 {
                i.errors.push(msg);
            }
        });
    }

    fn progress(&self, bytes: u64, files: u64) {
        self.update(|i| {
            i.done_bytes += bytes;
            i.top_done += bytes;
            i.done_files += files;
        });
    }

    fn add_skip(&self, src: &Path) {
        let (b, f) = tree_size(src);
        self.progress(b, f);
        self.update(|i| i.skipped += f);
    }

    /// Wait while paused; Err when stopped.
    fn checkpoint(&self) -> Result<(), Stopped> {
        while self.job.pause.load(Ordering::SeqCst) && !self.job.cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
        }
        if self.job.cancel.load(Ordering::SeqCst) { Err(Stopped) } else { Ok(()) }
    }

    fn ask(&mut self, src: &Path, dst: &Path, sm: &Metadata, dm: &Metadata) -> Result<FsChoice, Stopped> {
        let dirs = sm.is_dir() && dm.is_dir();
        if let Some(c) = if dirs { self.sticky_dir } else { self.sticky_file } {
            return Ok(c);
        }
        let conflict = FsConflict {
            source: self.st.virt(src),
            dest: self.st.virt(dst),
            src_dir: sm.is_dir(),
            src_size: sm.len(),
            src_mtime: sm.mtime(),
            dst_dir: dm.is_dir(),
            dst_size: dm.len(),
            dst_mtime: dm.mtime(),
        };
        let before = self.job.info.lock().unwrap().state.clone();
        self.update(|i| {
            i.conflict = Some(conflict);
            i.state = "conflict".into();
        });
        let mut a = self.job.answer.lock().unwrap();
        *a = None;
        let answer = loop {
            if self.job.cancel.load(Ordering::SeqCst) {
                break None;
            }
            if let Some(x) = a.take() {
                break Some(x);
            }
            a = self.job.wake.wait_timeout(a, Duration::from_millis(500)).unwrap().0;
        };
        drop(a);
        self.update(|i| {
            i.conflict = None;
            i.state = if before == "conflict" { "running".into() } else { before };
        });
        let Some((choice, all)) = answer else { return Err(Stopped) };
        if all {
            if dirs { self.sticky_dir = Some(choice) } else { self.sticky_file = Some(choice) }
        }
        if choice == FsChoice::Stop {
            self.job.cancel.store(true, Ordering::SeqCst);
            return Err(Stopped);
        }
        Ok(choice)
    }

    /// Copy or move `src` to `dst`. Ok(true) when it fully arrived.
    fn item(&mut self, src: &Path, mut dst: PathBuf) -> Result<bool, Stopped> {
        self.checkpoint()?;
        let sm = match fs::symlink_metadata(src) {
            Ok(m) => m,
            Err(e) => {
                self.fail(self.st.virt(src), e.into());
                return Ok(false);
            }
        };
        let mut merge = false;
        let mut replace = false;
        if let Ok(dm) = fs::symlink_metadata(&dst) {
            if self.skip_identical && sm.is_file() && dm.is_file() && sm.len() == dm.len() && sm.mtime() == dm.mtime() {
                // Already there: a move just drops the source.
                self.progress(sm.len(), 1);
                self.update(|i| i.skipped += 1);
                if self.op == FsOp::Move {
                    fs::remove_file(src).ok();
                }
                return Ok(true);
            }
            match self.ask(src, &dst, &sm, &dm)? {
                FsChoice::KeepBoth => dst = free_name(&dst, sm.is_dir(), false),
                FsChoice::Replace => replace = true,
                FsChoice::Merge if sm.is_dir() && dm.is_dir() => merge = true,
                FsChoice::Merge => dst = free_name(&dst, sm.is_dir(), false),
                FsChoice::Skip | FsChoice::Stop => {
                    self.add_skip(src);
                    return Ok(false);
                }
            }
        }
        let dst_dir = fs::symlink_metadata(&dst).map(|m| m.is_dir()).unwrap_or(false);

        // Same filesystem: a move is a rename.
        if self.op == FsOp::Move && !merge {
            let simple = !replace || (!sm.is_dir() && !dst_dir);
            let (b, f) = tree_size(src);
            if simple {
                match fs::rename(src, &dst) {
                    Ok(()) => {
                        self.progress(b, f);
                        return Ok(true);
                    }
                    Err(e) if e.raw_os_error() == Some(18) => {}
                    Err(e) => {
                        self.fail(self.st.virt(src), e.into());
                        return Ok(false);
                    }
                }
            } else {
                // Replacing a folder (or a file with a folder): put it beside, then swap.
                let tmp = dst.with_file_name(format!(".{}.smtmp", dst.file_name().unwrap_or_default().to_string_lossy()));
                if fs::rename(src, &tmp).is_ok() {
                    let gone = if dst_dir { fs::remove_dir_all(&dst) } else { fs::remove_file(&dst) };
                    match gone.and_then(|_| fs::rename(&tmp, &dst)) {
                        Ok(()) => self.progress(b, f),
                        Err(e) => self.fail(self.st.virt(&dst), e.into()),
                    }
                    return Ok(true);
                }
            }
        }

        let ft = sm.file_type();
        if ft.is_dir() {
            // A replaced folder is built beside the old one and swapped in at the end.
            let build = if replace { dst.with_file_name(format!(".{}.smtmp", dst.file_name().unwrap_or_default().to_string_lossy())) } else { dst.clone() };
            if !merge {
                if let Err(e) = fs::create_dir(&build) {
                    if !(replace && e.kind() == std::io::ErrorKind::AlreadyExists) {
                        self.fail(self.st.virt(&dst), e.into());
                        self.add_skip(src);
                        return Ok(false);
                    }
                }
                fs::set_permissions(&build, fs::Permissions::from_mode(sm.mode() & 0o7777)).ok();
                self.own(&build, &sm);
            }
            let mut ok = true;
            let mut kids: Vec<_> = fs::read_dir(src).into_iter().flatten().flatten().collect();
            kids.sort_by_key(|e| e.file_name());
            for e in kids {
                ok &= self.item(&e.path(), build.join(e.file_name()))?;
            }
            if replace {
                if ok {
                    let gone = if dst_dir { fs::remove_dir_all(&dst) } else { fs::remove_file(&dst) };
                    if let Err(e) = gone.and_then(|_| fs::rename(&build, &dst)) {
                        self.fail(self.st.virt(&dst), e.into());
                        ok = false;
                    }
                } else {
                    self.fail(self.st.virt(&dst), anyhow::anyhow!("not everything copied, so the original was kept"));
                    fs::remove_dir_all(&build).ok();
                }
            }
            if let Ok(d) = File::open(&dst) {
                d.set_modified(sm.modified().unwrap_or(SystemTime::now())).ok();
            }
            if self.op == FsOp::Move && ok {
                fs::remove_dir(src).ok();
            }
            return Ok(ok);
        }

        if replace && dst_dir {
            if let Err(e) = fs::remove_dir_all(&dst) {
                self.fail(self.st.virt(&dst), e.into());
                self.add_skip(src);
                return Ok(false);
            }
        }
        let current = self.st.virt(src);
        self.update(|i| i.current = current);
        let r = if ft.is_symlink() {
            (|| -> Result<()> {
                let target = fs::read_link(src)?;
                if replace {
                    fs::remove_file(&dst).ok();
                }
                std::os::unix::fs::symlink(target, &dst)?;
                self.own(&dst, &sm);
                Ok(())
            })()
            .map(|_| self.progress(0, 1))
        } else if ft.is_file() {
            match self.copy_file(src, &dst, &sm) {
                Ok(()) => {
                    self.update(|i| i.done_files += 1);
                    Ok(())
                }
                Err(None) => return Err(Stopped),
                Err(Some(e)) => Err(e),
            }
        } else {
            self.progress(0, 1);
            Err(anyhow::anyhow!("special file (device, socket or pipe) skipped"))
        };
        match r {
            Ok(()) => {
                if self.op == FsOp::Move {
                    if let Err(e) = fs::remove_file(src) {
                        self.fail(self.st.virt(src), anyhow::Error::from(e).context("copied, but the original couldn't be removed"));
                    }
                }
                Ok(true)
            }
            Err(e) => {
                self.fail(self.st.virt(src), e);
                Ok(false)
            }
        }
    }

    /// Copies keep the destination folder's owner; moves keep their own.
    fn own(&self, p: &Path, sm: &Metadata) {
        if self.op == FsOp::Move {
            self.st.quiet_chown(p, sm.uid(), sm.gid());
        } else {
            self.st.inherit(p);
        }
    }

    /// Err(None) when stopped (the partial copy is removed), Err(Some) on failure
    /// (the partial copy stays so a resume continues it).
    fn copy_file(&self, src: &Path, dst: &Path, sm: &Metadata) -> Result<(), Option<anyhow::Error>> {
        let name = dst.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let part = dst.with_file_name(format!(".{name}.smpart"));
        let io = |e: std::io::Error| Some(anyhow::Error::from(e));
        let input = File::open(src).map_err(io)?;
        let have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let start = if self.resumed && have <= sm.len() { have } else { 0 };
        // O_NOFOLLOW: a symlink planted in a share (by an SMB user, say) must not redirect
        // a root-owned write to a system file.
        let out = fs::OpenOptions::new().write(true).create(true).truncate(start == 0).custom_flags(libc::O_NOFOLLOW).open(&part).map_err(io)?;
        if start > 0 {
            self.progress(start, 0);
        }
        let r = copy::copy(&input, &out, start, |n| {
            self.progress(n, 0);
            self.checkpoint()
        });
        match r {
            Ok(()) => {}
            Err(copy::Error::Stopped(_)) => {
                drop(out);
                fs::remove_file(&part).ok();
                return Err(None);
            }
            Err(copy::Error::Io(e)) => return Err(io(e)),
        }
        out.set_permissions(fs::Permissions::from_mode(sm.mode() & 0o7777)).map_err(io)?;
        out.set_modified(sm.modified().unwrap_or(SystemTime::now())).map_err(io)?;
        out.sync_data().map_err(io)?;
        drop(out);
        self.own(&part, sm);
        fs::rename(&part, dst).map_err(io)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for(st: &State, id: u64, want: &str) {
        for _ in 0..500 {
            if st.jobs().iter().any(|j| j.id == id && j.state == want) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("job {id} never became {want}: {:?}", st.jobs().iter().map(|j| (j.id, j.state.clone())).collect::<Vec<_>>());
    }

    #[test]
    fn transfers_take_turns() {
        let root = std::env::temp_dir().join(format!("sm-queue-test-{}", std::process::id()));
        fs::remove_dir_all(&root).ok();
        for d in ["src", "d1", "d2"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        fs::write(root.join("src/a.txt"), b"hello").unwrap();
        let st: &'static State = Box::leak(Box::new(State { root: root.clone(), mock: true, jobs: Mutex::default(), next_id: Mutex::new(1), store: None, queue: Mutex::default(), turn: Condvar::new() }));
        // Something else holds the turn.
        st.queue.lock().unwrap().push(999);
        let a = st.transfer(FsOp::Copy, vec!["/src/a.txt".into()], "/d1".into(), true).unwrap();
        let b = st.transfer(FsOp::Copy, vec!["/src/a.txt".into()], "/d2".into(), true).unwrap();
        wait_for(st, a, "queued");
        wait_for(st, b, "queued");
        // A move within one filesystem doesn't wait.
        let m = st.transfer(FsOp::Move, vec!["/src/a.txt".into()], "/d2".into(), true).unwrap();
        wait_for(st, m, "done");
        fs::rename(root.join("d2/a.txt"), root.join("src/a.txt")).unwrap();
        // Stopping a queued job ends it without running.
        st.control(b, FsJobAction::Cancel).unwrap();
        wait_for(st, b, "stopped");
        assert!(!root.join("d2/a.txt").exists());
        // Once the turn is free the next one runs.
        st.queue.lock().unwrap().retain(|&q| q != 999);
        st.turn.notify_all();
        wait_for(st, a, "done");
        assert_eq!(fs::read(root.join("d1/a.txt")).unwrap(), b"hello");
        assert!(st.queue.lock().unwrap().is_empty());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn pause_stop_and_resume() {
        let root = std::env::temp_dir().join(format!("sm-pause-test-{}", std::process::id()));
        fs::remove_dir_all(&root).ok();
        for d in ["src", "d1"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let st: &'static State = Box::leak(Box::new(State { root: root.clone(), mock: true, jobs: Mutex::default(), next_id: Mutex::new(1), store: None, queue: Mutex::default(), turn: Condvar::new() }));
        // Empty space, so only as much is written as gets copied before the pause.
        File::create(root.join("src/big")).unwrap().set_len(2 << 30).unwrap();
        let part = root.join("d1/.big.smpart");
        let id = st.transfer(FsOp::Copy, vec!["/src/big".into()], "/d1".into(), true).unwrap();
        let done = || st.jobs()[0].done_bytes;
        while done() == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        st.control(id, FsJobAction::Pause).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let at = done();
        std::thread::sleep(Duration::from_millis(300));
        assert!(at == done() && at < 2 << 30 && part.exists());
        st.control(id, FsJobAction::Cancel).unwrap();
        wait_for(st, id, "stopped");
        assert!(!part.exists() && !root.join("d1/big").exists());
        st.control(id, FsJobAction::Dismiss).unwrap();
        // One cut off by a restart goes on after what already arrived.
        fs::write(root.join("src/a"), vec![1u8; 20 << 20]).unwrap();
        st.queue.lock().unwrap().push(999);
        let id = st.transfer(FsOp::Copy, vec!["/src/a".into()], "/d1".into(), true).unwrap();
        wait_for(st, id, "queued");
        st.control(id, FsJobAction::Cancel).unwrap();
        wait_for(st, id, "stopped");
        st.queue.lock().unwrap().clear();
        let job = st.job(id).unwrap();
        job.cancel.store(false, Ordering::SeqCst);
        job.info.lock().unwrap().state = "interrupted".into();
        fs::write(root.join("d1/.a.smpart"), vec![2u8; 5000]).unwrap();
        st.control(id, FsJobAction::Resume).unwrap();
        wait_for(st, id, "done");
        let got = fs::read(root.join("d1/a")).unwrap();
        assert!(got.len() == 20 << 20 && got[..5000].iter().all(|&b| b == 2) && got[5000..].iter().all(|&b| b == 1));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn sensitive_paths() {
        for p in ["/", "/data", "/etc/fstab", "/root/x", "/usr/bin/ls", "/var/lib/x", "/home/u/.ssh/authorized_keys", "/home/u/.bashrc", "/srv/x/.config/a", "/mnt/pool/.hidden"] {
            assert!(write_sensitive(p), "{p}");
        }
        for p in ["/home/u/file", "/mnt/pool/photos/a.jpg", "/srv/share/doc", "/data/movies/x.mkv", "/tmp/x", "/media/usb/a"] {
            assert!(!write_sensitive(p), "{p}");
        }
        for p in ["/etc/shadow", "/root/notes", "/etc/ssh/ssh_host_ed25519_key", "/home/u/.ssh/id_ed25519", "/etc/server-manager/tls/key.pem"] {
            assert!(read_sensitive(p, false), "{p}");
        }
        for p in ["/etc/fstab", "/etc/sshd", "/home/u/file", "/etc/shadowx", "/rootfs/a"] {
            assert!(!read_sensitive(p, false), "{p}");
        }
        // Zipping or copying a folder reads what's inside.
        for p in ["/", "/etc", "/home", "/home/u", "/var/lib"] {
            assert!(read_sensitive(p, true) && !read_sensitive("/home/u/photos", true), "{p}");
        }
    }

    #[test]
    fn paths() {
        assert_eq!(clean("/a//b/").unwrap(), "/a/b");
        assert_eq!(clean("/").unwrap(), "/");
        assert!(clean("/a/../etc").is_err());
        assert!(clean("a/b").is_err());
        assert_eq!(parent("/a/b"), "/a");
        assert_eq!(parent("/a"), "/");
        assert!(within("/tank/x", "/tank") && !within("/tanker", "/tank") && within("/x", "/"));
    }

    #[test]
    fn mountinfo() {
        let t = "22 1 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw\n\
                 30 22 8:1 / /boot/efi rw - vfat /dev/sda1 rw\n\
                 31 22 9:0 / /tank rw - ext4 /dev/md0 rw\n\
                 32 22 0:5 / /var/lib/docker/overlay2/x/merged rw - overlay overlay rw\n\
                 33 22 9:1 / /mnt/my\\040disk rw - xfs /dev/md1 rw\n";
        let m = parse_mountinfo(t);
        assert_eq!(m.iter().map(|m| m.point.as_str()).collect::<Vec<_>>(), ["/", "/tank", "/mnt/my disk"]);
    }

    #[test]
    fn copy_names() {
        let d = std::env::temp_dir().join(format!("sm-names-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("a.txt"), "").unwrap();
        fs::write(d.join("a 2.txt"), "").unwrap();
        assert_eq!(free_name(&d.join("a.txt"), false, false).file_name().unwrap(), "a 3.txt");
        assert_eq!(free_name(&d.join("a.txt"), false, true).file_name().unwrap(), "a copy.txt");
        fs::remove_dir_all(d).unwrap();
    }
}
