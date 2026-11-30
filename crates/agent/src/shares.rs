//! Reading and safely changing smb.conf and /etc/exports.
//!
//! Every change: check the file hasn't changed since the UI loaded it (etag),
//! edit in place (see smbconf / exports), validate (testparm), back up the
//! current file, replace it atomically, reload (smbcontrol / exportfs -ra), and
//! restore the backup if the reload fails.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use proto::{ConfigBackup, NfsConfig, PathInfo, ShareFile, SharesInfo, SmbConfig};
use tokio::process::Command;
use tracing::{info, warn};

use crate::exports::Exports;
use crate::smbconf::Conf;

const SMB_CONF: &str = "/etc/samba/smb.conf";
const EXPORTS: &str = "/etc/exports";
const FSTAB: &str = "/etc/fstab";
const FINDMNT: &str = "/usr/bin/findmnt";
const SYSTEMCTL: &str = "/usr/bin/systemctl";
const TESTPARM: &str = "/usr/bin/testparm";
const SMBCONTROL: &str = "/usr/bin/smbcontrol";
const EXPORTFS: &str = "/usr/sbin/exportfs";
const KEEP_BACKUPS: usize = 30;

pub struct Store {
    mock: bool,
    backup_dir: PathBuf,
    /// Serializes edits so two saves can't interleave.
    lock: tokio::sync::Mutex<()>,
    mock_files: Mutex<HashMap<&'static str, String>>,
    mock_backups: Mutex<Vec<(ShareFile, ConfigBackup, String)>>,
}

/// Stable content hash (FNV-1a) used as the edit precondition.
pub fn etag(text: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn file_path(f: ShareFile) -> &'static str {
    match f {
        ShareFile::Samba => SMB_CONF,
        ShareFile::Exports => EXPORTS,
        ShareFile::Fstab => FSTAB,
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Store {
    pub fn new(mock: bool, state_dir: Option<&Path>) -> Self {
        let mut files = HashMap::new();
        if mock {
            files.insert(SMB_CONF, crate::mock::SMB_CONF.to_string());
            files.insert(EXPORTS, crate::mock::EXPORTS.to_string());
            files.insert(FSTAB, crate::mock::FSTAB.to_string());
        }
        Self {
            mock,
            backup_dir: state_dir.map(|d| d.join("share-backups")).unwrap_or_else(|| PathBuf::from("/var/lib/server-manager/share-backups")),
            lock: tokio::sync::Mutex::new(()),
            mock_files: Mutex::new(files),
            mock_backups: Mutex::new(vec![]),
        }
    }

    /// Current contents and etag of a managed file.
    pub async fn current(&self, f: ShareFile) -> Result<(String, String)> {
        let t = self.read(f).await?.context("file missing")?;
        Ok((etag(&t), t))
    }

    /// The file's contents; None when the service isn't installed.
    async fn read(&self, f: ShareFile) -> Result<Option<String>> {
        if self.mock {
            return Ok(self.mock_files.lock().unwrap().get(file_path(f)).cloned());
        }
        match tokio::fs::read_to_string(file_path(f)).await {
            Ok(t) => Ok(Some(t)),
            // /etc/exports may not exist yet on a fresh nfs-kernel-server install.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Ok((f == ShareFile::Exports && Path::new(EXPORTFS).exists()).then(String::new))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub async fn info(&self, smb_running: bool, nfs_running: bool) -> Result<SharesInfo> {
        let smb = self.read(ShareFile::Samba).await?.map(|t| {
            let c = Conf::parse(&t);
            let global = c.sections().into_iter().find(|(n, _)| n.eq_ignore_ascii_case("global")).map(|(_, p)| p).unwrap_or_default();
            let mut shares = c.shares();
            for s in shares.iter_mut().filter(|s| !s.path.is_empty() && !s.path.contains('%')) {
                s.path_info = self.path_info(&s.path);
            }
            SmbConfig { etag: etag(&t), running: smb_running, global, shares }
        });
        let nfs = self.read(ShareFile::Exports).await?.map(|t| {
            let mut exports = Exports::parse(&t).exports();
            for e in exports.iter_mut() {
                e.path_info = self.path_info(&e.path);
            }
            NfsConfig { etag: etag(&t), running: nfs_running, exports }
        });
        Ok(SharesInfo { smb, nfs })
    }

    pub fn path_info(&self, path: &str) -> Option<PathInfo> {
        if self.mock {
            let exists = crate::mock::DIRS.contains(&path);
            return Some(PathInfo { exists, owner: "root".into(), group: if exists { "family".into() } else { String::new() }, mode: if exists { 0o2775 } else { 0 } });
        }
        use std::os::unix::fs::MetadataExt;
        Some(match std::fs::metadata(path) {
            Ok(m) => PathInfo { exists: m.is_dir(), owner: crate::accounts::user_name(m.uid()), group: crate::accounts::group_name(m.gid()), mode: m.mode() & 0o7777 },
            Err(_) => PathInfo { exists: false, owner: String::new(), group: String::new(), mode: 0 },
        })
    }

    /// Apply `edit` to the current file and install the result safely.
    pub async fn update(&self, f: ShareFile, expected: &str, note: String, edit: impl FnOnce(&str) -> Result<String>) -> Result<String> {
        let _guard = self.lock.lock().await;
        let current = self.read(f).await?.context("not installed")?;
        if etag(&current) != expected {
            bail!("{} was changed since you opened this page (by hand or in another tab). Reload and try again.", file_path(f));
        }
        let new = edit(&current)?;
        if new == current {
            return Ok("No changes".into());
        }
        self.install(f, &current, &new, &note).await?;
        Ok(note)
    }

    async fn install(&self, f: ShareFile, current: &str, new: &str, note: &str) -> Result<()> {
        if self.mock {
            if new.contains("bogus") {
                bail!("testparm: Unknown parameter encountered: \"bogus\"");
            }
            let b = ConfigBackup { id: now_ms().to_string(), time_ms: now_ms(), size: current.len() as u64, note: note.to_string() };
            self.mock_backups.lock().unwrap().insert(0, (f, b, current.to_string()));
            self.mock_files.lock().unwrap().insert(file_path(f), new.to_string());
            info!(file = file_path(f), "{note} (mock)");
            return Ok(());
        }
        let path = file_path(f);
        let dir = Path::new(path).parent().unwrap();
        let tmp = dir.join(format!(".{}.server-manager.tmp", Path::new(path).file_name().unwrap().to_string_lossy()));
        tokio::fs::write(&tmp, new).await.with_context(|| format!("writing {}", tmp.display()))?;
        let result = async {
            if let Ok(meta) = std::fs::metadata(path) {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(meta.permissions().mode() & 0o7777))?;
            }
            match f {
                ShareFile::Samba => validate_smb(current, &tmp).await?,
                ShareFile::Fstab => validate_fstab(current, &tmp).await?,
                ShareFile::Exports => {}
            }
            self.backup(f, current, note)?;
            tokio::fs::rename(&tmp, path).await?;
            if let Err(e) = reload(f).await {
                warn!("{path}: reload failed, restoring previous version: {e:#}");
                tokio::fs::write(path, current).await?;
                let _ = reload(f).await;
                bail!("{e:#}\nThe previous version was restored.");
            }
            Ok(())
        }
        .await;
        let _ = tokio::fs::remove_file(&tmp).await;
        if result.is_ok() {
            info!(file = path, "{note}");
        }
        result
    }

    fn backup(&self, f: ShareFile, text: &str, note: &str) -> Result<()> {
        let dir = self.backup_dir.join(dir_name(f));
        std::fs::create_dir_all(&dir)?;
        let id = now_ms().to_string();
        std::fs::write(dir.join(format!("{id}.conf")), text)?;
        std::fs::write(dir.join(format!("{id}.note")), format!("Before: {note}"))?;
        // Prune the oldest.
        let mut list = self.list_backups(f);
        if list.len() > KEEP_BACKUPS {
            for b in list.drain(KEEP_BACKUPS..) {
                let _ = std::fs::remove_file(dir.join(format!("{}.conf", b.id)));
                let _ = std::fs::remove_file(dir.join(format!("{}.note", b.id)));
            }
        }
        Ok(())
    }

    fn list_backups(&self, f: ShareFile) -> Vec<ConfigBackup> {
        let dir = self.backup_dir.join(dir_name(f));
        let mut out: Vec<ConfigBackup> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let id = name.strip_suffix(".conf")?.to_string();
                let time_ms = id.parse().ok()?;
                let note = std::fs::read_to_string(dir.join(format!("{id}.note"))).unwrap_or_default();
                Some(ConfigBackup { size: e.metadata().map(|m| m.len()).unwrap_or(0), id, time_ms, note })
            })
            .collect();
        out.sort_by(|a, b| b.time_ms.cmp(&a.time_ms));
        out
    }

    pub fn backups(&self, f: ShareFile) -> Vec<ConfigBackup> {
        if self.mock {
            return self.mock_backups.lock().unwrap().iter().filter(|b| b.0 == f).map(|b| ConfigBackup { note: format!("Before: {}", b.1.note), ..b.1.clone() }).collect();
        }
        self.list_backups(f)
    }

    pub async fn restore(&self, f: ShareFile, id: &str) -> Result<String> {
        if !id.chars().all(|c| c.is_ascii_digit()) || id.is_empty() {
            bail!("invalid backup id");
        }
        let text = if self.mock {
            self.mock_backups.lock().unwrap().iter().find(|b| b.0 == f && b.1.id == id).map(|b| b.2.clone())
        } else {
            std::fs::read_to_string(self.backup_dir.join(dir_name(f)).join(format!("{id}.conf"))).ok()
        }
        .context("backup not found")?;
        let current = self.read(f).await?.context("not installed")?;
        let note = "Restored an earlier version".to_string();
        let tag = etag(&current);
        self.update(f, &tag, note, |_| Ok(text)).await
    }

    /// Subdirectories of `path` (no hidden ones), for the folder picker.
    pub fn list_dirs(&self, path: &str) -> Result<(String, Vec<String>)> {
        if !proto::validate::share_path(path) {
            bail!("invalid path");
        }
        if self.mock {
            let base = path.trim_end_matches('/');
            let prefix = format!("{base}/");
            let mut dirs: Vec<String> = crate::mock::DIRS
                .iter()
                .filter_map(|d| d.strip_prefix(&prefix))
                .filter(|rest| !rest.is_empty() && !rest.contains('/'))
                .map(str::to_string)
                .collect();
            dirs.sort();
            return Ok((if base.is_empty() { "/".into() } else { base.to_string() }, dirs));
        }
        let real = std::fs::canonicalize(path).with_context(|| format!("{path} doesn't exist"))?;
        let mut dirs: Vec<String> = std::fs::read_dir(&real)?
            .flatten()
            .filter(|e| e.metadata().map(|m| m.is_dir()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.'))
            .collect();
        dirs.sort_by_key(|d| d.to_lowercase());
        dirs.truncate(500);
        Ok((real.to_string_lossy().into_owned(), dirs))
    }
}

fn dir_name(f: ShareFile) -> &'static str {
    match f {
        ShareFile::Samba => "smb.conf",
        ShareFile::Exports => "exports",
        ShareFile::Fstab => "fstab",
    }
}

/// Problems testparm reports, ignoring ones the current file already had
/// (so an old warning never blocks an unrelated edit).
async fn validate_smb(current: &str, candidate: &Path) -> Result<()> {
    async fn problems(file: &Path) -> Result<(bool, Vec<String>)> {
        let out = Command::new(TESTPARM).args(["-s", "--suppress-prompt"]).arg(file).output().await.context("running testparm")?;
        let err = String::from_utf8_lossy(&out.stderr);
        let lines = err
            .lines()
            .map(str::trim)
            .filter(|l| {
                let u = l.to_ascii_lowercase();
                u.contains("unknown parameter") || u.contains("error") || u.contains("invalid") || u.contains("ignoring")
            })
            .map(str::to_string)
            .collect();
        Ok((out.status.success(), lines))
    }
    let tmp_old = candidate.with_extension("old");
    tokio::fs::write(&tmp_old, current).await?;
    let before = problems(&tmp_old).await.map(|p| p.1).unwrap_or_default();
    let _ = tokio::fs::remove_file(&tmp_old).await;
    let (ok, after) = problems(candidate).await?;
    let new: Vec<String> = after.into_iter().filter(|l| !before.contains(l)).collect();
    if !ok || !new.is_empty() {
        bail!("testparm rejected the change:\n{}", if new.is_empty() { "exit status non-zero".to_string() } else { new.join("\n") });
    }
    Ok(())
}

/// `findmnt --verify` errors in the new fstab that the current one doesn't have.
async fn validate_fstab(current: &str, candidate: &Path) -> Result<()> {
    async fn errors(file: &Path) -> Vec<String> {
        let Ok(out) = Command::new(FINDMNT).args(["--verify", "--tab-file"]).arg(file).output().await else { return vec![] };
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        // "[E] ..." lines are errors; keep the target line before each for context.
        let mut last = String::new();
        let mut errs = vec![];
        for l in text.lines() {
            let t = l.trim();
            if t.starts_with("[E]") {
                errs.push(format!("{last}: {}", t.trim_start_matches("[E]").trim()));
            } else if !t.starts_with('[') && !t.is_empty() {
                last = t.to_string();
            }
        }
        errs
    }
    let old = candidate.with_extension("old");
    tokio::fs::write(&old, current).await?;
    let before = errors(&old).await;
    let _ = tokio::fs::remove_file(&old).await;
    let new: Vec<String> = errors(candidate).await.into_iter().filter(|e| !before.contains(e)).collect();
    if !new.is_empty() {
        bail!("findmnt --verify rejected the change:\n{}", new.join("\n"));
    }
    Ok(())
}

async fn reload(f: ShareFile) -> Result<()> {
    let (prog, args): (&str, &[&str]) = match f {
        ShareFile::Samba => (SMBCONTROL, &["smbd", "reload-config"]),
        ShareFile::Exports => (EXPORTFS, &["-ra"]),
        // systemd generates mount units from fstab.
        ShareFile::Fstab => (SYSTEMCTL, &["daemon-reload"]),
    };
    let out = Command::new(prog).args(args).output().await.with_context(|| format!("running {prog}"))?;
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        // smbd not running: nothing to reload, the file is still valid.
        if f == ShareFile::Samba && (err.contains("Can't find pid") || err.contains("No replies")) {
            return Ok(());
        }
        bail!("{} failed: {}", prog.rsplit('/').next().unwrap(), if err.is_empty() { out.status.to_string() } else { err });
    }
    Ok(())
}
