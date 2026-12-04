//! Changing md array membership, and finding out why disks drop out.
//!
//! Every command is a fixed program path with a fixed argv; device names are
//! validated, and anything that will be written to (added, partitioned) must be
//! in the candidate list computed right before the change.

use std::collections::HashMap;
use std::process::Stdio;

use anyhow::{Context, Result, bail};
use proto::validate::{block_name, parent_disk, partition_of, serial as valid_serial};
use proto::{Disk, DiskStability, Health, Issue, MdArray, MemberOp, RaidCandidate};
use serde::Deserialize;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::info;

const MDADM: &str = "/usr/sbin/mdadm";
const SFDISK: &str = "/usr/sbin/sfdisk";
const LSBLK: &str = "/usr/bin/lsblk";
const UDEVADM: &str = "/usr/bin/udevadm";
const SMARTCTL: &str = "/usr/sbin/smartctl";
pub const RULES: &str = "/etc/udev/rules.d/61-server-manager-disk-timeouts.rules";

async fn run(prog: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(prog).args(args).output().await.with_context(|| format!("running {prog}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("").trim().to_string();
        let name = prog.rsplit('/').next().unwrap_or(prog);
        bail!("{name} {}: {}", args.first().copied().unwrap_or(""), if err.is_empty() { format!("exit {}", out.status) } else { err });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn dev(name: &str) -> String {
    format!("/dev/{name}")
}

// ---------- block device tree ----------

/// One lsblk node (`lsblk -J -b -o NAME,TYPE,SIZE,FSTYPE,MOUNTPOINTS,MODEL,SERIAL`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Node {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, deserialize_with = "num_or_str")]
    pub size: u64,
    #[serde(default)]
    pub fstype: Option<String>,
    #[serde(default)]
    pub mountpoints: Option<Vec<Option<String>>>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub serial: Option<String>,
    #[serde(default)]
    pub children: Option<Vec<Node>>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default, deserialize_with = "opt_num")]
    pub fssize: Option<u64>,
    #[serde(default, deserialize_with = "opt_num")]
    pub fsused: Option<u64>,
}

fn opt_num<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    })
}

fn num_or_str<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_u64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    })
}

impl Node {
    pub fn children(&self) -> &[Node] {
        self.children.as_deref().unwrap_or(&[])
    }
    pub fn mounted(&self) -> bool {
        self.mountpoints.as_ref().is_some_and(|m| m.iter().any(Option::is_some))
    }
    /// Mounted, or held by something stacked on top (md, LVM, dm-crypt …).
    pub fn busy(&self) -> bool {
        self.mounted() || self.children().iter().any(|c| c.kind != "part" || c.busy())
    }
}

pub async fn block_tree() -> Result<Vec<Node>> {
    #[derive(Deserialize)]
    struct Out {
        blockdevices: Vec<Node>,
    }
    let json = run(LSBLK, &["-J", "-b", "-o", "NAME,TYPE,SIZE,FSTYPE,MOUNTPOINTS,MODEL,SERIAL,LABEL,UUID,FSSIZE,FSUSED"]).await?;
    Ok(serde_json::from_str::<Out>(&json)?.blockdevices)
}

// ---------- candidates ----------

/// What adding to an array needs to know about it.
#[derive(Debug, Clone, Default)]
pub struct ArrayInfo {
    pub uuid: Option<String>,
    /// Smallest current member device, in bytes.
    pub member_size: u64,
    /// For arrays built on partitions: (member disk to copy the table from, partition number, its size).
    pub copy_from: Option<(String, String, u64)>,
}

pub async fn array_info(arr: &MdArray) -> ArrayInfo {
    let size_of = |d: &str| {
        std::fs::read_to_string(format!("/sys/class/block/{d}/size")).ok().and_then(|s| s.trim().parse::<u64>().ok()).map(|s| s * 512)
    };
    let uuid = run(MDADM, &["--detail", "--export", &dev(&arr.name)])
        .await
        .ok()
        .and_then(|t| export_field(&t, "MD_UUID"));
    info_from(arr, uuid, size_of)
}

pub fn info_from(arr: &MdArray, uuid: Option<String>, size_of: impl Fn(&str) -> Option<u64>) -> ArrayInfo {
    let member_size = arr.members.iter().filter_map(|m| size_of(&m.device)).min().unwrap_or(0);
    let copy_from = arr
        .members
        .iter()
        .filter(|m| m.state.contains("in_sync"))
        .chain(arr.members.iter())
        .find_map(|m| {
            let parent = parent_disk(&m.device)?;
            let n = m.device[parent.len()..].trim_start_matches('p').to_string();
            Some((parent.to_string(), n, size_of(parent)?))
        });
    ArrayInfo { uuid, member_size, copy_from }
}

fn export_field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).map(|v| v.trim().to_string())
}

/// The md superblock UUID on a device, if it has one.
pub async fn superblock_uuid(device: &str) -> Option<String> {
    let t = run(MDADM, &["--examine", "--export", &dev(device)]).await.ok()?;
    export_field(&t, "MD_UUID")
}

/// Everything that could join `arr`. Disks in use (mounted, in an array, under LVM …)
/// are left out; unused ones that hold data are listed but blocked.
pub fn candidates(
    arr: &ArrayInfo,
    tree: &[Node],
    uuid_of: &HashMap<String, String>,
    health: impl Fn(&str) -> Option<Health>,
) -> Vec<RaidCandidate> {
    let mut out = vec![];
    for disk in tree.iter().filter(|n| n.kind == "disk" && proto::validate::disk_name(&n.name)) {
        let model = disk.model.clone().unwrap_or_default().trim().to_string();
        let serial = disk.serial.clone().unwrap_or_default().trim().to_string();
        let mut push = |device: &str, size: u64, former: bool, from: Option<String>, blocked: Option<String>| {
            let blocked = blocked.or_else(|| {
                let need = if from.is_some() { arr.copy_from.as_ref().map(|c| c.2).unwrap_or(0) } else { arr.member_size };
                (size < need).then(|| format!("Too small: needs at least {}", gb(need)))
            });
            out.push(RaidCandidate {
                device: device.to_string(),
                disk: disk.name.clone(),
                size_bytes: size,
                model: model.clone(),
                serial: serial.clone(),
                former_member: former,
                partition_from: from,
                health: health(&disk.name),
                blocked,
            });
        };
        let parts: Vec<&Node> = disk.children().iter().filter(|c| c.kind == "part").collect();
        let units: Vec<&Node> = if parts.is_empty() { vec![disk] } else { parts.clone() };

        // A blank disk: no partitions, no signature.
        if parts.is_empty() && disk.fstype.is_none() && !disk.busy() {
            match &arr.copy_from {
                Some((src, n, _)) => push(&partition_of(&disk.name, n), disk.size, false, Some(src.clone()), None),
                None => push(&disk.name, disk.size, false, None, None),
            }
            continue;
        }
        let mut other_data = vec![];
        for u in units {
            if u.busy() {
                continue;
            }
            match u.fstype.as_deref() {
                Some("linux_raid_member") => match (uuid_of.get(&u.name), &arr.uuid) {
                    (Some(a), Some(b)) if a == b => push(&u.name, u.size, true, None, None),
                    _ => push(
                        &u.name,
                        u.size,
                        false,
                        None,
                        Some("Holds a RAID superblock from another array: zero it first (mdadm --zero-superblock)".into()),
                    ),
                },
                Some(fs) => other_data.push(format!("{} ({fs})", u.name)),
                // An empty partition you made yourself: usable as it is.
                None if u.name != disk.name && u.children().is_empty() => push(&u.name, u.size, false, None, None),
                None => {}
            }
        }
        // Unused disks with data: show why they can't be used, unless part of the disk is in use anyway.
        if !other_data.is_empty() && !disk.busy() {
            push(&disk.name, disk.size, false, None, Some(format!("Has data: {}. Wipe it first (wipefs -a)", other_data.join(", "))));
        }
    }
    out
}

fn gb(b: u64) -> String {
    if b >= 1_000_000_000_000 { format!("{:.1} TB", b as f64 / 1e12) } else { format!("{:.0} GB", b as f64 / 1e9) }
}

/// Unused devices carrying an md superblock (worth an `mdadm --examine`).
pub fn idle_raid_members(tree: &[Node]) -> Vec<String> {
    let mut out = vec![];
    for n in tree {
        if n.fstype.as_deref() == Some("linux_raid_member") && !n.busy() {
            out.push(n.name.clone());
        }
        out.extend(idle_raid_members(n.children()));
    }
    out
}

/// `arr` None: devices for a new array (blank disks as themselves, empty partitions).
pub async fn candidates_live(arr: Option<&MdArray>, health: impl Fn(&str) -> Option<Health>) -> Result<Vec<RaidCandidate>> {
    let info = match arr {
        Some(a) => array_info(a).await,
        None => ArrayInfo::default(),
    };
    let tree = block_tree().await?;
    let mut uuids = HashMap::new();
    for d in idle_raid_members(&tree) {
        if let Some(u) = superblock_uuid(&d).await {
            uuids.insert(d, u);
        }
    }
    Ok(candidates(&info, &tree, &uuids, health))
}

// ---------- member operations ----------

/// Checks that don't need the system: is this operation sensible for this array?
pub fn check_op(arr: &MdArray, device: &str, op: MemberOp, with: Option<&str>, cands: &[RaidCandidate]) -> Result<()> {
    if !block_name(device) {
        bail!("invalid device name");
    }
    let redundant = !matches!(arr.level.as_str(), "raid0" | "linear" | "unknown");
    let member = arr.members.iter().find(|m| m.device == device);
    let usable = |d: &str| cands.iter().find(|c| c.device == d && c.blocked.is_none());
    match op {
        MemberOp::Fail => {
            let m = member.with_context(|| format!("{device} is not in {}", arr.name))?;
            if m.state.contains("faulty") {
                bail!("{device} is already marked faulty");
            }
            let spare = m.state.contains("spare");
            if !redundant && !spare {
                bail!("{} ({}) has no redundancy: failing a member would destroy it", arr.name, arr.level);
            }
            if !spare && (arr.degraded > 0 || arr.sync.as_ref().is_some_and(|s| s.action != "check" && s.action != "repair")) {
                bail!("{} is degraded or rebuilding: failing another member could lose data", arr.name);
            }
        }
        MemberOp::Remove => {
            let m = member.with_context(|| format!("{device} is not in {}", arr.name))?;
            if !(m.state.contains("faulty") || m.state.contains("spare")) {
                bail!("only faulty or spare members can be removed; mark {device} faulty first");
            }
        }
        MemberOp::ReAdd => {
            let c = usable(device).with_context(|| format!("{device} can't be re-added to {}", arr.name))?;
            if !c.former_member {
                bail!("{device} was not a member of {}", arr.name);
            }
        }
        MemberOp::Add => {
            if arr.state == "inactive" {
                bail!("{} is not running", arr.name);
            }
            usable(device).with_context(|| format!("{device} is not available to add"))?;
        }
        MemberOp::Replace => {
            let m = member.with_context(|| format!("{device} is not in {}", arr.name))?;
            if !redundant || !m.state.contains("in_sync") {
                bail!("only an in-sync member of a redundant array can be replaced");
            }
            if arr.degraded > 0 || arr.sync.is_some() {
                bail!("{} must be healthy and idle to replace a member; add a disk to rebuild it instead", arr.name);
            }
            let w = with.context("choose the new disk")?;
            usable(w).with_context(|| format!("{w} is not available"))?;
        }
    }
    Ok(())
}

/// Carry out a checked operation. Returns a short note for the UI.
pub async fn member_op(arr: &MdArray, device: &str, op: MemberOp, with: Option<&str>, cands: &[RaidCandidate]) -> Result<String> {
    check_op(arr, device, op, with, cands)?;
    let md = dev(&arr.name);
    let cand = |d: &str| cands.iter().find(|c| c.device == d).cloned();
    match op {
        MemberOp::Fail => {
            run(MDADM, &[&md, "--fail", &dev(device)]).await?;
            Ok(format!("{device} marked faulty; remove it next"))
        }
        MemberOp::Remove => {
            run(MDADM, &[&md, "--remove", &dev(device)]).await?;
            Ok(format!("{device} removed from {}", arr.name))
        }
        MemberOp::ReAdd => match run(MDADM, &[&md, "--re-add", &dev(device)]).await {
            Ok(_) => Ok(format!("{device} re-added: only blocks changed since it dropped out are resynced")),
            Err(e) => {
                info!("re-add of {device} failed ({e:#}); adding instead");
                run(MDADM, &[&md, "--add", &dev(device)]).await?;
                Ok(format!("{device} added back with a full rebuild (a quick re-add wasn't possible: {e:#})"))
            }
        },
        MemberOp::Add => {
            prepare(&cand(device).unwrap()).await?;
            run(MDADM, &[&md, "--add", &dev(device)]).await?;
            Ok(if arr.degraded > 0 { format!("{device} added; rebuilding {}", arr.name) } else { format!("{device} added as a spare") })
        }
        MemberOp::Replace => {
            let w = with.unwrap();
            prepare(&cand(w).unwrap()).await?;
            run(MDADM, &[&md, "--add", &dev(w)]).await?;
            run(MDADM, &[&md, "--replace", &dev(device), "--with", &dev(w)]).await?;
            Ok(format!("Copying {device} onto {w}; {device} is marked faulty when done"))
        }
    }
}

/// A blank disk for a partitioned array gets the member's partition table first.
async fn prepare(c: &RaidCandidate) -> Result<()> {
    let Some(src) = &c.partition_from else { return Ok(()) };
    let dump = run(SFDISK, &["--dump", &dev(src)]).await?;
    let script = sanitize_dump(&dump);
    info!(from = %src, to = %c.disk, "copying partition table");
    let mut child = Command::new(SFDISK)
        .args(["--wipe", "always", "--wipe-partitions", "always", &dev(&c.disk)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(script.as_bytes()).await?;
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        bail!("partitioning {} failed: {}", c.disk, String::from_utf8_lossy(&out.stderr).trim());
    }
    run(UDEVADM, &["settle"]).await?;
    if !std::path::Path::new(&dev(&c.device)).exists() {
        bail!("{} did not appear after partitioning {}", c.device, c.disk);
    }
    Ok(())
}

/// An `sfdisk --dump` made reusable on another disk: no disk/partition UUIDs (new ones
/// are generated), no device names, no LBA limits from the source disk's size.
pub fn sanitize_dump(dump: &str) -> String {
    let mut out = String::new();
    for line in dump.lines() {
        let l = line.trim();
        if l.is_empty() || ["label-id:", "device:", "first-lba:", "last-lba:"].iter().any(|p| l.starts_with(p)) {
            continue;
        }
        if let Some((_, fields)) = l.split_once(" : ") {
            let kept: Vec<&str> = fields.split(',').map(str::trim).filter(|f| !f.starts_with("uuid=")).collect();
            out.push_str(&kept.join(", "));
        } else {
            out.push_str(l);
        }
        out.push('\n');
    }
    out
}

// ---------- create / stop / wipe / grow ----------

/// GPT partition type for Linux RAID members.
const RAID_TYPE: &str = "A19D880F-05FC-4D3B-A006-743F0F84911E";
/// Left free at the end of each member, so a replacement disk that's a few
/// sectors smaller still fits.
const SLACK_MIB: u64 = 100;

pub struct CreatePlan {
    pub md: String,
    pub level: String,
    /// (blank disk to partition first, if any; member partition)
    pub members: Vec<(Option<String>, String)>,
    /// Size of the partitions created on blank disks.
    pub part_mib: u64,
}

pub fn min_disks(level: &str) -> Option<usize> {
    match level {
        "raid1" => Some(2),
        "raid5" => Some(3),
        "raid6" | "raid10" => Some(4),
        _ => None,
    }
}

/// Usable capacity of an array of `n` members of `member` bytes.
pub fn capacity(level: &str, n: u64, member: u64) -> u64 {
    match level {
        "raid1" => member,
        "raid5" => member * n.saturating_sub(1),
        "raid6" => member * n.saturating_sub(2),
        "raid10" => member * n / 2,
        _ => 0,
    }
}

/// Is `n` a whole disk with nothing on it and nothing using it?
fn blank(n: &Node) -> bool {
    n.kind == "disk" && n.children().is_empty() && n.fstype.is_none() && !n.busy()
}

/// An existing partition that's empty and unused: can become a member as is.
fn empty_partition(n: &Node) -> bool {
    n.kind == "part" && n.children().is_empty() && n.fstype.is_none() && !n.busy()
}

/// `devices` are blank whole disks (each gets one "Linux RAID" partition) and/or
/// empty partitions you made yourself (used as they are).
pub fn plan_create(level: &str, devices: &[String], name: &str, tree: &[Node], used_md: &[String]) -> Result<CreatePlan> {
    let min = min_disks(level).with_context(|| format!("unsupported level {level}"))?;
    if !proto::validate::label(name) {
        bail!("the name may use letters, digits, - and _ (up to 16)");
    }
    if devices.len() < min {
        bail!("{level} needs at least {min} members");
    }
    let mut disks_used = vec![];
    let mut members = vec![];
    let (mut min_disk, mut min_part) = (u64::MAX, u64::MAX);
    for d in devices {
        let n = find(tree, d).with_context(|| format!("unknown device {d}"))?;
        let disk = if n.kind == "disk" { d.as_str() } else { parent_disk(d).unwrap_or(d) };
        if disks_used.contains(&disk) {
            bail!("two members on {disk}: each member must be on a different disk");
        }
        disks_used.push(disk);
        if blank(n) {
            min_disk = min_disk.min(n.size);
            members.push((Some(d.clone()), partition_of(d, "1")));
        } else if empty_partition(n) {
            min_part = min_part.min(n.size);
            members.push((None, d.clone()));
        } else {
            bail!("{d} isn't empty (it has partitions, a filesystem, or is in use); wipe it first");
        }
    }
    // New partitions match the smallest member, minus some slack for future replacements.
    let from_disks = (min_disk >> 20).saturating_sub(1 + SLACK_MIB);
    let part_mib = from_disks.min(min_part >> 20);
    if part_mib < 1024 {
        bail!("members are too small");
    }
    let md = (0..10000).map(|i| format!("md{i}")).find(|m| !used_md.contains(m)).unwrap();
    Ok(CreatePlan { md, level: level.to_string(), members, part_mib })
}

pub async fn create(plan: &CreatePlan, name: &str) -> Result<String> {
    for disk in plan.members.iter().filter_map(|m| m.0.as_ref()) {
        info!(%disk, "partitioning for new array");
        let script = format!("label: gpt\nsize={}MiB, type={RAID_TYPE}, name=\"{name}\"\n", plan.part_mib);
        sfdisk_write(disk, &script).await?;
    }
    run(UDEVADM, &["settle"]).await?;
    let md = dev(&plan.md);
    let level = format!("--level={}", &plan.level[4..]);
    let count = format!("--raid-devices={}", plan.members.len());
    let label = format!("--name={name}");
    let parts: Vec<String> = plan.members.iter().map(|(_, p)| dev(p)).collect();
    let mut args = vec!["--create", md.as_str(), "--run", level.as_str(), count.as_str(), "--metadata=1.2", "--bitmap=internal", label.as_str()];
    args.extend(parts.iter().map(String::as_str));
    run(MDADM, &args).await?;
    persist_config(&plan.md).await;
    Ok(format!("Created /dev/{} ({}); it's syncing in the background and usable right away", plan.md, plan.level.to_uppercase()))
}

async fn sfdisk_write(disk: &str, script: &str) -> Result<()> {
    let mut child = Command::new(SFDISK)
        .args(["--wipe", "always", "--wipe-partitions", "always", &dev(disk)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(script.as_bytes()).await?;
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        bail!("partitioning {disk} failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// Record the array in mdadm.conf (so it keeps its name at boot) and refresh the initramfs.
async fn persist_config(md: &str) {
    const CONF: &str = "/etc/mdadm/mdadm.conf";
    let Ok(line) = run(MDADM, &["--detail", "--brief", &dev(md)]).await else { return };
    let line = line.lines().find(|l| l.starts_with("ARRAY")).unwrap_or("").trim().to_string();
    let uuid = line.split_whitespace().find_map(|w| w.strip_prefix("UUID=")).unwrap_or("");
    let conf = tokio::fs::read_to_string(CONF).await.unwrap_or_default();
    if line.is_empty() || uuid.is_empty() || conf.contains(uuid) {
        return;
    }
    let text = format!("{}{}# added by server-manager\n{line}\n", conf, if conf.ends_with('\n') || conf.is_empty() { "" } else { "\n" });
    if let Err(e) = tokio::fs::write(CONF, text).await {
        tracing::warn!("updating {CONF}: {e:#}");
        return;
    }
    if let Err(e) = run("/usr/sbin/update-initramfs", &["-u"]).await {
        tracing::warn!("update-initramfs: {e:#}");
    }
}

pub fn check_stop(arr: &MdArray, tree: &[Node]) -> Result<()> {
    if arr.state == "inactive" {
        return Ok(());
    }
    // Active: only if nothing mounts or holds it.
    let held = find(tree, &arr.name).is_some_and(|n| n.busy() || n.fstype.is_some());
    if held {
        bail!("/dev/{} is in use or holds a filesystem; only unused or inactive arrays can be stopped here", arr.name);
    }
    Ok(())
}

pub fn find<'a>(tree: &'a [Node], name: &str) -> Option<&'a Node> {
    tree.iter().find_map(|n| if n.name == name { Some(n) } else { find(n.children(), name) })
}

pub async fn stop(md: &str) -> Result<String> {
    run(MDADM, &["--stop", &dev(md)]).await?;
    Ok(format!("Stopped /dev/{md}. Its disks keep their RAID superblocks until wiped"))
}

pub fn check_wipe(disk: &str, confirm: &str, tree: &[Node]) -> Result<()> {
    if confirm != disk {
        bail!("type the disk name ({disk}) to confirm");
    }
    let n = tree.iter().find(|n| n.name == disk && n.kind == "disk").with_context(|| format!("unknown disk {disk}"))?;
    if n.busy() {
        bail!("{disk} is in use (mounted, or part of a running array); stop using it first");
    }
    Ok(())
}

pub async fn wipe(disk: &str, tree: &[Node]) -> Result<String> {
    const WIPEFS: &str = "/usr/sbin/wipefs";
    let n = tree.iter().find(|n| n.name == disk).context("unknown disk")?;
    for p in n.children() {
        run(WIPEFS, &["-a", &dev(&p.name)]).await?;
    }
    run(WIPEFS, &["-a", &dev(disk)]).await?;
    let _ = run(UDEVADM, &["settle"]).await;
    Ok(format!("{disk} wiped: no partitions or signatures left"))
}

pub fn check_grow(arr: &MdArray, kind: proto::GrowKind) -> Result<u32> {
    if arr.sync.is_some() || arr.degraded > 0 {
        bail!("/dev/{} must be healthy and idle to grow", arr.name);
    }
    match kind {
        proto::GrowKind::AddSpares => {
            if !matches!(arr.level.as_str(), "raid1" | "raid4" | "raid5" | "raid6") {
                bail!("{} can't be reshaped onto more disks here", arr.level);
            }
            let spares = arr.members.iter().filter(|m| m.state == "spare").count() as u32;
            if spares == 0 {
                bail!("add a disk as a spare first");
            }
            Ok(arr.raid_disks + spares)
        }
        proto::GrowKind::MaxSize => {
            if !arr.can_grow_size {
                bail!("the members have no unused space");
            }
            Ok(arr.raid_disks)
        }
    }
}

pub async fn grow(arr: &MdArray, kind: proto::GrowKind) -> Result<String> {
    let n = check_grow(arr, kind)?;
    let md = dev(&arr.name);
    match kind {
        proto::GrowKind::AddSpares => {
            run(MDADM, &["--grow", &md, &format!("--raid-devices={n}")]).await?;
            persist_config(&arr.name).await;
            Ok(format!("Growing /dev/{} to {n} disks; expand the filesystem when the reshape finishes", arr.name))
        }
        proto::GrowKind::MaxSize => {
            run(MDADM, &["--grow", &md, "--size=max"]).await?;
            Ok(format!("/dev/{} now uses the full disks; expand the filesystem when the resync finishes", arr.name))
        }
    }
}

// ---------- drop-out diagnostics ----------

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Events {
    pub md_failures: u32,
    pub link_resets: u32,
    pub last_ms: Option<u64>,
}

/// Count kernel log lines (`-o short-unix`) per disk. `ata_port` maps "ata3" → "sdc".
pub fn parse_events(text: &str, ata_port: &HashMap<String, String>) -> HashMap<String, Events> {
    let mut out: HashMap<String, Events> = HashMap::new();
    for line in text.lines() {
        let ts = line.split_whitespace().next().and_then(|t| t.parse::<f64>().ok()).map(|t| (t * 1000.0) as u64);
        let (disk, md) = if let Some((_, rest)) = line.split_once("Disk failure on ") {
            let d = rest.split([',', ' ']).next().unwrap_or("");
            (parent_disk(d).unwrap_or(d).to_string(), true)
        } else if line.contains("hard resetting link") {
            let Some(port) = line.split_whitespace().find_map(|w| w.strip_suffix(':').filter(|p| p.starts_with("ata"))) else { continue };
            let port = port.split('.').next().unwrap_or(port);
            let Some(d) = ata_port.get(port) else { continue };
            (d.clone(), false)
        } else {
            continue;
        };
        let e = out.entry(disk).or_default();
        if md { e.md_failures += 1 } else { e.link_resets += 1 }
        e.last_ms = e.last_ms.max(ts);
    }
    out
}

/// Where the kernel-log matches are kept between restarts (set by main; unset in mock).
pub static KLOG_FILE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static KLOG: tokio::sync::Mutex<KernelLog> = tokio::sync::Mutex::const_new(KernelLog { loaded: false, scanned: 0, lines: vec![] });
/// The latest result, for requests (which never wait on the search).
static KLOG_TEXT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// How far back disk trouble is looked for; older lines are dropped.
const KLOG_DAYS: i64 = 90;
pub const KLOG_REFRESH: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Called by the agent's background loop: brings the saved disk-trouble lines up to date.
pub async fn refresh_kernel_log() {
    let text = KLOG.lock().await.refresh().await;
    *KLOG_TEXT.lock().unwrap() = text;
}

/// The kernel-log lines about disk trouble from the past 90 days. Searching 90 days
/// of a multi-GB journal takes minutes of CPU, so it's done once in the background
/// (and saved); after that only what was logged since the last search is read.
#[derive(serde::Serialize, Deserialize)]
struct KernelLog {
    #[serde(skip)]
    loaded: bool,
    /// Unix seconds when the last search started.
    scanned: i64,
    /// Matching lines, short-unix format.
    lines: Vec<String>,
}

impl KernelLog {
    async fn refresh(&mut self) -> String {
        let file = KLOG_FILE.get();
        if !self.loaded {
            self.loaded = true;
            if let Some(saved) = file.and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice::<KernelLog>(&b).ok()) {
                self.scanned = saved.scanned;
                self.lines = saved.lines;
            }
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let oldest = now - KLOG_DAYS * 86400;
        {
            // A little overlap so nothing logged during the last search is missed; repeats are dropped below.
            let since = if self.scanned > oldest { self.scanned - 60 } else { oldest };
            let out = crate::journal::command()
                .args(["_TRANSPORT=kernel", "--no-pager", "-o", "short-unix", "--grep", "Disk failure on|hard resetting link"])
                .arg(format!("--since=@{since}"))
                .stderr(Stdio::null())
                .output()
                .await;
            // exit 1 just means nothing matched.
            if let Some(out) = out.ok().filter(|o| o.status.success() || o.status.code() == Some(1)) {
                let seen: std::collections::HashSet<String> = self.lines.iter().cloned().collect();
                let text = String::from_utf8_lossy(&out.stdout);
                self.lines.extend(text.lines().filter(|l| l.starts_with(|c: char| c.is_ascii_digit()) && !seen.contains(*l)).map(str::to_string));
                self.scanned = now;
            }
        }
        self.lines.retain(|l| l.split_whitespace().next().and_then(|t| t.parse::<f64>().ok()).is_some_and(|t| t as i64 >= oldest));
        if let Some(f) = file {
            if let Ok(b) = serde_json::to_vec(&*self) {
                let tmp = f.with_extension("tmp");
                if std::fs::write(&tmp, b).is_ok() {
                    let _ = std::fs::rename(&tmp, f);
                }
            }
        }
        self.lines.join("\n")
    }
}

async fn kernel_events() -> HashMap<String, Events> {
    // ataN port of each SATA disk, from its sysfs path (…/ata3/host2/…/block/sdc).
    let mut ports = HashMap::new();
    if let Ok(rd) = std::fs::read_dir("/sys/block") {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Ok(p) = std::fs::canonicalize(e.path()) {
                if let Some(port) = p.iter().map(|c| c.to_string_lossy().into_owned()).find(|c| c.starts_with("ata") && c[3..].chars().all(|x| x.is_ascii_digit())) {
                    ports.insert(port, name);
                }
            }
        }
    }
    let text = KLOG_TEXT.lock().unwrap().clone();
    parse_events(&text, &ports)
}

/// SCT error recovery control: ("enabled"|"disabled"|"unsupported"|"unknown", read limit ds).
async fn erc(disk: &str) -> (String, Option<u32>) {
    let Ok(out) = Command::new(SMARTCTL).args(["--json=c", "--nocheck=standby", "-l", "scterc", &dev(disk)]).output().await else {
        return ("unknown".into(), None);
    };
    let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) else { return ("unknown".into(), None) };
    erc_from_json(&v)
}

pub fn erc_from_json(v: &Value) -> (String, Option<u32>) {
    let asleep = v.pointer("/smartctl/messages").and_then(Value::as_array).is_some_and(|m| {
        m.iter().any(|x| x.get("string").and_then(Value::as_str).is_some_and(|s| s.to_ascii_uppercase().contains("STANDBY")))
    });
    if asleep {
        return ("unknown".into(), None);
    }
    match v.pointer("/ata_sct_erc/read") {
        Some(r) if r.get("enabled").and_then(Value::as_bool) == Some(true) => {
            ("enabled".into(), r.get("deciseconds").and_then(Value::as_u64).map(|d| d as u32))
        }
        Some(_) => ("disabled".into(), None),
        None => ("unsupported".into(), None),
    }
}

fn timeout_of(disk: &str) -> Option<u32> {
    std::fs::read_to_string(format!("/sys/block/{disk}/device/timeout")).ok()?.trim().parse().ok()
}

pub async fn stability(disks: &[Disk]) -> Vec<DiskStability> {
    let events = kernel_events().await;
    let mut out = vec![];
    for d in disks.iter().filter(|d| !d.arrays.is_empty()) {
        let (erc_state, read_ds) = if d.transport == "sata" {
            if d.standby { ("unknown".into(), None) } else { erc(&d.name).await }
        } else {
            ("n/a".into(), None)
        };
        let ev = events.get(&d.name).cloned().unwrap_or_default();
        out.push(assess(d, ev, erc_state, read_ds, timeout_of(&d.name)));
    }
    out
}

/// Turn the raw facts into issues and a suggested fix.
pub fn assess(d: &Disk, ev: Events, erc: String, erc_read_ds: Option<u32>, timeout_s: Option<u32>) -> DiskStability {
    let mut issues = vec![];
    let arrays = d.arrays.join(", ");
    if ev.md_failures > 0 {
        let n = ev.md_failures;
        issues.push(Issue {
            level: Health::Warn,
            text: format!("Dropped out of {arrays} {n} time{} in the kernel log (past 90 days)", if n == 1 { "" } else { "s" }),
        });
    }
    if ev.link_resets > 0 {
        let n = ev.link_resets;
        issues.push(Issue {
            level: Health::Warn,
            text: format!("{n} SATA link reset{}: usually a cable, backplane or power problem", if n == 1 { "" } else { "s" }),
        });
    }
    if let Some(n) = d.smart.as_ref().and_then(|s| s.crc_errors).filter(|n| *n > 0) {
        issues.push(Issue { level: Health::Warn, text: format!("{n} interface CRC errors: data corrupted on the cable") });
    }
    let t = timeout_s.unwrap_or(30);
    let fix = match erc.as_str() {
        "disabled" if t < 60 => {
            issues.push(Issue {
                level: Health::Warn,
                text: format!("Error recovery control is off: a hard-to-read sector can stall the drive past the kernel's {t} s timeout, and md drops it"),
            });
            Some("Enable error recovery control at 7 s (now and at every boot)".to_string())
        }
        "unsupported" if t < 120 => {
            issues.push(Issue {
                level: Health::Warn,
                text: format!("Drive has no error recovery control and the kernel gives up after {t} s: a slow sector read can make md drop it"),
            });
            Some("Raise the kernel timeout for this drive to 180 s (now and at every boot)".to_string())
        }
        _ => None,
    };
    let fix = fix.filter(|_| valid_serial(&d.serial));
    DiskStability {
        disk: d.name.clone(),
        model: d.model.clone(),
        arrays: d.arrays.clone(),
        md_failures: ev.md_failures,
        link_resets: ev.link_resets,
        last_event_ms: ev.last_ms,
        crc_errors: d.smart.as_ref().and_then(|s| s.crc_errors),
        erc,
        erc_read_ds,
        timeout_s,
        issues,
        fix,
    }
}

/// Apply the fix `assess` suggested, now and persistently (udev rule keyed on serial).
pub async fn fix_timeouts(s: &DiskStability, serial: &str) -> Result<String> {
    if s.fix.is_none() || !valid_serial(serial) {
        bail!("nothing to fix on {}", s.disk);
    }
    let base = format!(r#"ACTION=="add|change", SUBSYSTEM=="block", ENV{{DEVTYPE}}=="disk", ENV{{ID_SERIAL_SHORT}}=="{serial}""#);
    let (rule, msg) = if s.erc == "disabled" {
        run(SMARTCTL, &["-q", "errorsonly", "-l", "scterc,70,70", &dev(&s.disk)]).await?;
        (format!(r#"{base}, RUN+="{SMARTCTL} -q errorsonly -l scterc,70,70 /dev/%k""#), "Error recovery control set to 7 s")
    } else {
        tokio::fs::write(format!("/sys/block/{}/device/timeout", s.disk), "180").await?;
        (format!(r#"{base}, ATTR{{device/timeout}}="180""#), "Kernel timeout raised to 180 s")
    };
    let existing = tokio::fs::read_to_string(RULES).await.unwrap_or_default();
    let tag = format!(r#"ENV{{ID_SERIAL_SHORT}}=="{serial}""#);
    let mut lines: Vec<String> = existing.lines().filter(|l| !l.starts_with('#') && !l.contains(&tag) && !l.trim().is_empty()).map(String::from).collect();
    lines.push(rule);
    let text = format!(
        "# Managed by server-manager: md-friendly error handling for RAID disks.\n# One line per drive serial; edit in the web UI or delete this file to undo.\n{}\n",
        lines.join("\n")
    );
    tokio::fs::write(RULES, text).await?;
    run(UDEVADM, &["control", "--reload"]).await?;
    Ok(format!("{msg} on {} (kept across reboots)", s.disk))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proto::MdMember;

    fn node(name: &str, kind: &str, size: u64, fs: Option<&str>, children: Vec<Node>) -> Node {
        Node { name: name.into(), kind: kind.into(), size, fstype: fs.map(Into::into), children: (!children.is_empty()).then_some(children), ..Default::default() }
    }

    fn md0() -> MdArray {
        MdArray {
            name: "md0".into(),
            level: "raid5".into(),
            state: "clean".into(),
            size_bytes: 0,
            raid_disks: 3,
            degraded: 1,
            members: vec![
                MdMember { device: "sdb1".into(), slot: 0, state: "in_sync".into() },
                MdMember { device: "sdc1".into(), slot: 1, state: "in_sync".into() },
            ],
            sync: None,
            mismatch_cnt: None,
            last_sync_action: None,
            can_grow_size: false,
        }
    }

    #[test]
    fn finds_candidates() {
        let t = 8_000_000_000_000;
        let raid = || node("md0", "raid5", 0, None, vec![]);
        let tree = vec![
            node("sdb", "disk", t, None, vec![node("sdb1", "part", t - 1000, Some("linux_raid_member"), vec![raid()])]),
            node("sdc", "disk", t, None, vec![node("sdc1", "part", t - 1000, Some("linux_raid_member"), vec![raid()])]),
            // dropped out of md0: superblock still there, not assembled
            node("sdd", "disk", t, None, vec![node("sdd1", "part", t - 1000, Some("linux_raid_member"), vec![])]),
            node("sdf", "disk", t, None, vec![]),                                      // blank
            node("sdg", "disk", 2_000_000_000_000, None, vec![]),                     // blank, too small
            node("sdh", "disk", t, None, vec![node("sdh1", "part", t, Some("ext4"), vec![])]), // has data
            node("sdi", "disk", t, None, vec![node("sdi1", "part", t, Some("linux_raid_member"), vec![])]), // other array
            node("loop0", "loop", 100, Some("squashfs"), vec![]),
            node("sdj", "disk", t, None, vec![node("sdj1", "part", t - 1000, None, vec![])]), // empty partition
        ];
        let arr = md0();
        let sizes = |d: &str| Some(if d.ends_with('1') { t - 1000 } else if d == "sdg" { 2_000_000_000_000 } else { t });
        let info = info_from(&arr, Some("U0".into()), sizes);
        assert_eq!(info.copy_from, Some(("sdb".into(), "1".into(), t)));
        let uuids = HashMap::from([("sdd1".to_string(), "U0".to_string()), ("sdi1".to_string(), "OTHER".to_string())]);
        let c = candidates(&info, &tree, &uuids, |_| None);
        let get = |d: &str| c.iter().find(|x| x.device == d).unwrap_or_else(|| panic!("{d} missing: {c:?}"));
        assert!(get("sdd1").former_member && get("sdd1").blocked.is_none());
        assert_eq!(get("sdf1").partition_from.as_deref(), Some("sdb"));
        assert!(get("sdf1").blocked.is_none());
        assert!(get("sdg1").blocked.as_deref().unwrap().starts_with("Too small"));
        assert!(get("sdh").blocked.as_deref().unwrap().contains("ext4"));
        assert!(get("sdi1").blocked.is_some());
        assert!(get("sdj1").blocked.is_none() && get("sdj1").partition_from.is_none());
        assert!(!c.iter().any(|x| x.disk == "sdb" || x.disk == "sdc" || x.disk == "loop0"));

        check_op(&arr, "sdd1", MemberOp::ReAdd, None, &c).unwrap();
        check_op(&arr, "sdf1", MemberOp::Add, None, &c).unwrap();
        assert!(check_op(&arr, "sdh", MemberOp::Add, None, &c).is_err());
        assert!(check_op(&arr, "sdf1", MemberOp::ReAdd, None, &c).is_err());
        // degraded: no failing or replacing members
        assert!(check_op(&arr, "sdb1", MemberOp::Fail, None, &c).is_err());
        assert!(check_op(&arr, "sdb1", MemberOp::Replace, Some("sdf1"), &c).is_err());
        assert!(check_op(&arr, "sdb1", MemberOp::Remove, None, &c).is_err());
        let healthy = MdArray { degraded: 0, ..arr };
        check_op(&healthy, "sdb1", MemberOp::Fail, None, &c).unwrap();
        check_op(&healthy, "sdb1", MemberOp::Replace, Some("sdf1"), &c).unwrap();
    }

    #[test]
    fn plans_create() {
        let t = 8_000_000_000_000;
        let tree = vec![
            node("sdf", "disk", t, None, vec![]),
            node("sdg", "disk", t - 5_000_000, None, vec![]),
            node("sdh", "disk", t, None, vec![node("sdh1", "part", t, Some("ext4"), vec![])]),
            node("nvme2n1", "disk", t, None, vec![]),
        ];
        let used = vec!["md0".to_string(), "md1".to_string()];
        let p = plan_create("raid1", &["sdf".into(), "nvme2n1".into()], "data", &tree, &used).unwrap();
        assert_eq!(p.md, "md2");
        assert_eq!(p.members, vec![(Some("sdf".into()), "sdf1".into()), (Some("nvme2n1".into()), "nvme2n1p1".into())]);
        let p = plan_create("raid1", &["sdf".into(), "sdg".into()], "data", &tree, &used).unwrap();
        assert_eq!(p.part_mib, ((t - 5_000_000) >> 20) - 101, "sized to the smallest disk");
        assert!(plan_create("raid5", &["sdf".into(), "sdg".into()], "data", &tree, &used).is_err(), "too few");
        assert!(plan_create("raid1", &["sdf".into(), "sdh".into()], "data", &tree, &used).is_err(), "has data");
        // your own empty partitions are used as they are; new ones match them
        let tree2 = vec![
            node("sdf", "disk", t, None, vec![]),
            node("sdi", "disk", t, None, vec![node("sdi1", "part", 4_000_000_000_000, None, vec![]), node("sdi2", "part", 1 << 30, Some("ext4"), vec![])]),
            node("sdj", "disk", t, None, vec![node("sdj1", "part", 4_000_000_000_000, None, vec![])]),
        ];
        let p = plan_create("raid5", &["sdi1".into(), "sdj1".into(), "sdf".into()], "data", &tree2, &used).unwrap();
        assert_eq!(p.members, vec![(None, "sdi1".into()), (None, "sdj1".into()), (Some("sdf".into()), "sdf1".into())]);
        assert_eq!(p.part_mib, 4_000_000_000_000u64 >> 20);
        assert!(plan_create("raid1", &["sdi1".into(), "sdi2".into()], "data", &tree2, &used).is_err(), "same disk");
        assert!(plan_create("raid1", &["sdi2".into(), "sdj1".into()], "data", &tree2, &used).is_err(), "sdi2 has a filesystem");
        assert!(plan_create("raid1", &["sdf".into(), "sdf".into()], "data", &tree, &used).is_err(), "twice");
        assert!(plan_create("raid1", &["sdf".into(), "sdg".into()], "bad name", &tree, &used).is_err());
        assert_eq!(capacity("raid6", 6, 8), 32);
    }

    #[test]
    fn checks_grow_and_wipe() {
        let mut a = md0();
        a.degraded = 0;
        a.raid_disks = 2;
        assert!(check_grow(&a, proto::GrowKind::AddSpares).is_err(), "no spare");
        a.members.push(MdMember { device: "sdd1".into(), slot: 2, state: "spare".into() });
        assert_eq!(check_grow(&a, proto::GrowKind::AddSpares).unwrap(), 3);
        assert!(check_grow(&a, proto::GrowKind::MaxSize).is_err());
        a.sync = Some(proto::MdSync { action: "resync".into(), percent: 1.0, speed_kib_s: None, finish_minutes: None });
        assert!(check_grow(&a, proto::GrowKind::AddSpares).is_err(), "busy");

        let tree = vec![
            node("sdb", "disk", 1, None, vec![node("sdb1", "part", 1, Some("linux_raid_member"), vec![node("md0", "raid5", 1, None, vec![])])]),
            node("sdh", "disk", 1, None, vec![node("sdh1", "part", 1, Some("ext4"), vec![])]),
        ];
        assert!(check_wipe("sdh", "sdh", &tree).is_ok());
        assert!(check_wipe("sdh", "sdb", &tree).is_err());
        assert!(check_wipe("sdb", "sdb", &tree).is_err(), "in an array");
        let md = node("md0", "raid5", 1, None, vec![]);
        let mut mounted = md.clone();
        mounted.mountpoints = Some(vec![Some("/tank".into())]);
        assert!(check_stop(&md0(), &[node("sdb", "disk", 1, None, vec![node("sdb1", "part", 1, None, vec![mounted])])]).is_err());
        assert!(check_stop(&md0(), &[node("sdb", "disk", 1, None, vec![node("sdb1", "part", 1, None, vec![md])])]).is_ok());
    }

    #[test]
    fn sanitizes_dump() {
        let dump = "label: gpt\nlabel-id: 1111-2222\ndevice: /dev/sdb\nunit: sectors\nfirst-lba: 2048\nlast-lba: 15628053134\nsector-size: 512\n\n/dev/sdb1 : start=        2048, size= 15628051087, type=A19D880F-05FC-4D3B-A006-743F0F84911E, uuid=AAAA-BBBB, name=\"raid\"\n";
        assert_eq!(
            sanitize_dump(dump),
            "label: gpt\nunit: sectors\nsector-size: 512\nstart=        2048, size= 15628051087, type=A19D880F-05FC-4D3B-A006-743F0F84911E, name=\"raid\"\n"
        );
    }

    #[test]
    fn counts_events() {
        let log = "\
1732000000.000000 alpha kernel: ata3: hard resetting link
1732000001.000000 alpha kernel: ata3.00: something else
1732000002.500000 alpha kernel: md/raid:md0: Disk failure on sdc1, disabling device.
1732000003.000000 alpha kernel: ata9: hard resetting link
1732000004.000000 alpha kernel: md/raid1:md1: Disk failure on nvme0n1p1, disabling device.
";
        let ports = HashMap::from([("ata3".to_string(), "sdc".to_string())]);
        let e = parse_events(log, &ports);
        assert_eq!(e["sdc"], Events { md_failures: 1, link_resets: 1, last_ms: Some(1732000002500) });
        assert_eq!(e["nvme0n1"].md_failures, 1);
        assert_eq!(e.len(), 2);
    }

    #[test]
    fn reads_erc() {
        let on: Value = serde_json::from_str(r#"{"ata_sct_erc":{"read":{"enabled":true,"deciseconds":70},"write":{"enabled":true,"deciseconds":70}}}"#).unwrap();
        assert_eq!(erc_from_json(&on), ("enabled".into(), Some(70)));
        let off: Value = serde_json::from_str(r#"{"ata_sct_erc":{"read":{"enabled":false},"write":{"enabled":false}}}"#).unwrap();
        assert_eq!(erc_from_json(&off).0, "disabled");
        assert_eq!(erc_from_json(&serde_json::json!({})).0, "unsupported");
    }
}
