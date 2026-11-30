//! Filesystems on arrays and disks: list them with their fstab entries, create,
//! mount, unmount and expand. fstab itself is edited through shares::Store
//! (in place, validated, backed up, rolled back).

use anyhow::{Context, Result, bail};
use proto::{FstabEntry, Volume};
use tokio::process::Command;

use crate::fstab::{self, Entry};
use crate::raidops::Node;

/// Mount points that belong to the OS: listed, never changed here.
const SYSTEM: &[&str] = &["/", "/boot", "/boot/efi", "/usr", "/var", "/home", "[SWAP]"];
/// Signatures that aren't filesystems we'd mount.
const NOT_FS: &[&str] = &["linux_raid_member", "LVM2_member", "crypto_LUKS", "zfs_member"];
/// fstab types that aren't local block devices.
const VIRTUAL: &[&str] = &["swap", "tmpfs", "proc", "sysfs", "devpts", "nfs", "nfs4", "cifs", "smb3", "fuse", "none", "bind", "overlay", "efivarfs"];

pub fn is_system(mountpoint: &str) -> bool {
    SYSTEM.contains(&mountpoint)
}

/// Does fstab `spec` name this node?
fn spec_matches(spec: &str, n: &Node) -> bool {
    let by = |prefix: &str, v: &Option<String>| v.as_deref().is_some_and(|v| spec == format!("{prefix}{v}"));
    spec == format!("/dev/{}", n.name)
        || by("UUID=", &n.uuid)
        || by("/dev/disk/by-uuid/", &n.uuid)
        || by("LABEL=", &n.label)
        || by("/dev/disk/by-label/", &n.label)
}

fn collect<'a>(nodes: &'a [Node], out: &mut Vec<&'a Node>) {
    for n in nodes {
        if !out.iter().any(|x| x.name == n.name) {
            out.push(n);
        }
        collect(n.children(), out);
    }
}

/// A filesystem can be mounted in several places (bind mounts such as /var/tmp,
/// container mounts). Show the one that matters: a system mount point (/),
/// then the one in fstab, then the shortest path.
fn main_mountpoint(n: &Node, fstab: &[Entry]) -> Option<String> {
    let all: Vec<&String> = n.mountpoints.iter().flatten().flatten().collect();
    all.iter()
        .find(|m| is_system(m))
        .or_else(|| all.iter().find(|m| fstab.iter().any(|e| &e.mountpoint == **m)))
        .or_else(|| all.iter().min_by_key(|m| (m.matches('/').count(), m.len())))
        .map(|m| m.to_string())
}

/// Read the real filesystem size (blocks × block size) and only offer Expand
/// when the device is meaningfully bigger than that.
pub async fn refine_expand(vols: &mut [Volume]) {
    for v in vols.iter_mut().filter(|v| v.can_expand) {
        let real = match v.fstype.as_deref() {
            Some("ext4") => run("/usr/sbin/tune2fs", &["-l", &format!("/dev/{}", v.device)]).await.ok().and_then(|o| ext4_size(&o)),
            Some("xfs") => match v.mountpoint.as_deref() {
                Some(mp) => run("/usr/sbin/xfs_info", &[mp]).await.ok().and_then(|o| xfs_size(&o)),
                None => None,
            },
            _ => None,
        };
        v.can_expand = real.is_some_and(|r| v.size_bytes > r + (1u64 << 30));
    }
}

fn field(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|l| l.strip_prefix(key)).and_then(|r| r.trim().trim_start_matches(':').trim().parse().ok())
}

fn ext4_size(tune2fs: &str) -> Option<u64> {
    Some(field(tune2fs, "Block count:")? * field(tune2fs, "Block size:")?)
}

fn xfs_size(info: &str) -> Option<u64> {
    let data = info.lines().find(|l| l.trim_start().starts_with("data"))?;
    let num = |k: &str| data.split(k).nth(1)?.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u64>().ok();
    Some(num("bsize=")? * num("blocks=")?)
}

pub fn build(tree: &[Node], fstab: &[Entry]) -> Vec<Volume> {
    let mut all = vec![];
    collect(tree, &mut all);
    let mut out = vec![];
    let mut matched = vec![];
    for n in all {
        if matches!(n.kind.as_str(), "loop" | "rom") {
            continue;
        }
        let is_md = n.kind.starts_with("raid") || n.kind == "md" || n.kind == "linear";
        let fs = n.fstype.as_deref().filter(|f| !NOT_FS.contains(f));
        // Arrays always; disks and partitions only when they carry a filesystem.
        if !is_md && fs.is_none() {
            continue;
        }
        // An inactive (not running) array shows up with size 0: nothing to put a filesystem on.
        if is_md && n.size == 0 {
            continue;
        }
        let mountpoint = main_mountpoint(n, fstab);
        let entry = fstab
            .iter()
            .enumerate()
            .find(|(_, e)| spec_matches(&e.spec, n) || mountpoint.as_deref() == Some(e.mountpoint.as_str()))
            .map(|(i, e)| {
                matched.push(i);
                FstabEntry { spec: e.spec.clone(), mountpoint: e.mountpoint.clone(), fstype: e.fstype.clone(), options: e.options.clone() }
            });
        let system = fs == Some("swap")
            || mountpoint.as_deref().is_some_and(is_system)
            || entry.as_ref().is_some_and(|e| is_system(&e.mountpoint));
        // lsblk's FSSIZE leaves out ext4/xfs metadata (~1.5%), so this is only a
        // first pass; refine_expand() checks the real filesystem size.
        let can_expand = mountpoint.is_some()
            && matches!(fs, Some("ext4" | "xfs" | "btrfs"))
            && n.fssize.is_some_and(|f| n.size > f + (1u64 << 30));
        out.push(Volume {
            device: n.name.clone(),
            kind: n.kind.clone(),
            size_bytes: n.size,
            fstype: fs.map(str::to_string),
            label: n.label.clone(),
            uuid: n.uuid.clone(),
            mountpoint,
            fs_size: n.fssize,
            fs_used: n.fsused,
            fstab: entry,
            system,
            can_expand,
        });
    }
    // fstab entries whose device isn't here (unplugged disk, stopped array).
    for (i, e) in fstab.iter().enumerate() {
        if matched.contains(&i) || VIRTUAL.contains(&e.fstype.as_str()) || e.spec.starts_with("/swap") || e.mountpoint == "none" {
            continue;
        }
        out.push(Volume {
            fstab: Some(FstabEntry { spec: e.spec.clone(), mountpoint: e.mountpoint.clone(), fstype: e.fstype.clone(), options: e.options.clone() }),
            system: is_system(&e.mountpoint),
            kind: "missing".into(),
            ..Default::default()
        });
    }
    // Arrays first (md0, md1 …), then other devices by name.
    out.sort_by_key(|v| (!v.kind.starts_with("raid"), v.device.is_empty(), crate::mdstat::natural_key(&v.device)));
    out
}

async fn run(prog: &str, args: &[&str]) -> Result<String> {
    let out = tokio::time::timeout(std::time::Duration::from_secs(1800), Command::new(prog).args(args).output())
        .await
        .context("timed out")?
        .with_context(|| format!("running {prog}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("").trim().to_string();
        bail!("{} failed: {}", prog.rsplit('/').next().unwrap_or(prog), if err.is_empty() { out.status.to_string() } else { err });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Checks shared by the real and mock agents.
pub fn check_mkfs(v: &Volume, fstype: &str, label: &str) -> Result<()> {
    if !matches!(fstype, "ext4" | "xfs") {
        bail!("choose ext4 or xfs");
    }
    if !proto::validate::label(label) || (fstype == "xfs" && label.len() > 12) {
        bail!("label: letters, digits, - and _ (up to 16; 12 for xfs)");
    }
    if v.system || v.fstype.is_some() || v.mountpoint.is_some() {
        bail!("/dev/{} already holds a filesystem or is in use", v.device);
    }
    Ok(())
}

pub async fn mkfs(device: &str, fstype: &str, label: &str) -> Result<String> {
    let dev = format!("/dev/{device}");
    match fstype {
        // -m 1: 1% reserved for root instead of 5%, which is a lot on a big array.
        "ext4" => run("/usr/sbin/mkfs.ext4", &["-q", "-m", "1", "-L", label, &dev]).await?,
        _ => run("/usr/sbin/mkfs.xfs", &["-q", "-L", label, &dev]).await?,
    };
    let _ = run("/usr/bin/udevadm", &["settle"]).await;
    Ok(format!("Created {fstype} filesystem \"{label}\" on {dev}"))
}

/// The fstab entry for mounting `v` at `mountpoint`.
pub fn entry_for(v: &Volume, mountpoint: &str, options: &str) -> Result<Entry> {
    if v.system {
        bail!("system volumes aren't changed here");
    }
    if !proto::validate::data_mountpoint(mountpoint) {
        bail!("choose a mount point like /tank or /mnt/data (not inside /usr, /var, /etc …)");
    }
    if !fstab::valid_options(options) {
        bail!("invalid mount options");
    }
    let fstype = v.fstype.clone().context("create a filesystem first")?;
    let uuid = v.uuid.clone().context("the filesystem has no UUID")?;
    let spec = v.fstab.as_ref().map(|e| e.spec.clone()).unwrap_or(format!("UUID={uuid}"));
    Ok(Entry { spec, mountpoint: mountpoint.into(), pass: if fstype == "ext4" { "2".into() } else { "0".into() }, fstype, options: options.into(), dump: "0".into() })
}

/// Make sure the mount point is usable: create it, or refuse to hide existing files.
pub fn prepare_dir(mountpoint: &str) -> Result<()> {
    let p = std::path::Path::new(mountpoint);
    if p.exists() {
        if !p.is_dir() {
            bail!("{mountpoint} exists and isn't a folder");
        }
        let mounted = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default().lines().any(|l| l.split(' ').nth(1) == Some(mountpoint));
        if !mounted && std::fs::read_dir(p)?.next().is_some() {
            bail!("{mountpoint} isn't empty: mounting there would hide its files. Choose another folder or move them first");
        }
    } else {
        std::fs::create_dir_all(p)?;
    }
    Ok(())
}

/// Options for `mount -o remount,…`: fstab-only ones (nofail, noauto, x-systemd.*)
/// dropped, and an explicit atime mode so removing noatime switches back.
pub fn remount_options(options: &str) -> String {
    const ATIME: &[&str] = &["noatime", "relatime", "strictatime", "atime"];
    let mut out = vec!["remount".to_string()];
    for o in options.split(',').map(str::trim).filter(|o| !o.is_empty()) {
        let userspace = matches!(o, "defaults" | "nofail" | "auto" | "noauto" | "user" | "nouser" | "users" | "_netdev") || o.starts_with("x-") || o.starts_with("comment=");
        if !userspace {
            out.push(o.to_string());
        }
    }
    if !out.iter().any(|o| ATIME.contains(&o.as_str())) {
        out.push("relatime".into());
    }
    out.join(",")
}

pub async fn mount(mountpoint: &str, remount: Option<&str>) -> Result<()> {
    if let Some(options) = remount {
        run("/usr/bin/mount", &["-o", &remount_options(options), mountpoint]).await?;
    } else {
        run("/usr/bin/mount", &[mountpoint]).await?;
    }
    Ok(())
}

pub async fn unmount(mountpoint: &str) -> Result<()> {
    run("/usr/bin/umount", &[mountpoint]).await.map(|_| ()).map_err(|e| {
        if format!("{e:#}").contains("busy") {
            anyhow::anyhow!("{mountpoint} is busy: something has files open there (a share, a container, a shell). Stop it and try again")
        } else {
            e
        }
    })
}

pub async fn expand(v: &Volume) -> Result<String> {
    let mp = v.mountpoint.as_deref().context("mount it first")?;
    match v.fstype.as_deref() {
        Some("ext4") => run("/usr/sbin/resize2fs", &[&format!("/dev/{}", v.device)]).await?,
        Some("xfs") => run("/usr/sbin/xfs_growfs", &[mp]).await?,
        Some("btrfs") => run("/usr/bin/btrfs", &["filesystem", "resize", "max", mp]).await?,
        _ => bail!("can't expand this filesystem"),
    };
    Ok(format!("{mp} now fills /dev/{}", v.device))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(name: &str, kind: &str, fs: Option<&str>, mp: Option<&str>, children: Vec<Node>) -> Node {
        Node {
            name: name.into(),
            kind: kind.into(),
            size: 100 << 30,
            fstype: fs.map(Into::into),
            uuid: fs.map(|_| format!("u-{name}")),
            mountpoints: Some(vec![mp.map(Into::into)]),
            fssize: mp.map(|_| 50 << 30),
            children: (!children.is_empty()).then_some(children),
            ..Default::default()
        }
    }

    #[test]
    fn remount_opts() {
        assert_eq!(remount_options("defaults,nofail,noatime"), "remount,noatime");
        assert_eq!(remount_options("defaults,nofail"), "remount,relatime");
        assert_eq!(remount_options("defaults,x-systemd.device-timeout=10s,ro,noatime"), "remount,ro,noatime");
    }

    #[test]
    fn real_sizes() {
        assert_eq!(ext4_size("Filesystem volume name:   tank\nBlock count:              244190208\nReserved block count:     2441902\nBlock size:               4096\n"), Some(244190208 * 4096));
        let x = "meta-data=/dev/md1 isize=512    agcount=32, agsize=7629824 blks\n         =  sectsz=4096  attr=2\ndata     =                       bsize=4096   blocks=244154368, imaxpct=25\nnaming   =version 2              bsize=4096   ascii-ci=0\n";
        assert_eq!(xfs_size(x), Some(244154368 * 4096));
    }

    #[test]
    fn picks_main_mountpoint() {
        let mut root = n("md0", "raid1", Some("ext4"), None, vec![]);
        root.mountpoints = Some(vec![Some("/var/tmp".into()), Some("/".into())]);
        assert_eq!(main_mountpoint(&root, &[]).as_deref(), Some("/"));
        root.mountpoints = Some(vec![Some("/srv/x/bind".into()), Some("/data".into())]);
        assert_eq!(main_mountpoint(&root, &[]).as_deref(), Some("/data"));
    }

    #[test]
    fn lists_volumes() {
        let md0 = n("md0", "raid5", Some("ext4"), Some("/tank"), vec![]);
        let md2 = n("md2", "raid1", None, None, vec![]);
        let tree = vec![
            n("sda", "disk", None, None, vec![n("sda1", "part", Some("vfat"), Some("/boot/efi"), vec![]), n("sda2", "part", Some("ext4"), Some("/"), vec![])]),
            n("sdb", "disk", None, None, vec![n("sdb1", "part", Some("linux_raid_member"), None, vec![md0.clone(), ])]),
            n("sdc", "disk", None, None, vec![n("sdc1", "part", Some("linux_raid_member"), None, vec![md0, md2])]),
            n("loop0", "loop", Some("squashfs"), Some("/snap/x"), vec![]),
        ];
        let fstab = crate::fstab::Fstab::parse("UUID=u-md0 /tank ext4 defaults,nofail 0 2\nUUID=gone /old ext4 defaults 0 2\n/swap.img none swap sw 0 0\n").entries();
        let v = build(&tree, &fstab);
        let names: Vec<&str> = v.iter().map(|x| x.device.as_str()).collect();
        assert_eq!(names, ["md0", "md2", "sda1", "sda2", ""]);
        assert!(v[0].fstab.is_some() && v[0].can_expand && !v[0].system);
        assert!(v[1].fstype.is_none() && v[1].fstab.is_none());
        assert!(v[2].system && v[3].system);
        assert_eq!(v[4].kind, "missing");
        assert_eq!(v[4].fstab.as_ref().unwrap().mountpoint, "/old");

        assert!(check_mkfs(&v[1], "ext4", "data").is_ok());
        assert!(check_mkfs(&v[0], "ext4", "data").is_err());
        assert!(check_mkfs(&v[1], "ntfs", "data").is_err());
        let e = entry_for(&v[0], "/tank", "defaults,nofail,noatime").unwrap();
        assert_eq!((e.spec.as_str(), e.pass.as_str()), ("UUID=u-md0", "2"));
        assert!(entry_for(&v[0], "/usr/local/x", "defaults").is_err());
        assert!(entry_for(&v[2], "/data", "defaults").is_err(), "system");
    }
}
