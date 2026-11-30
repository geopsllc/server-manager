//! Linux software RAID status from /proc/mdstat, enriched with sysfs.

use anyhow::Result;
use proto::{MdArray, MdMember, MdSync};

pub async fn read() -> Result<Vec<MdArray>> {
    let text = tokio::fs::read_to_string("/proc/mdstat").await?;
    let mut arrays = parse(&text, |md, attr| std::fs::read_to_string(format!("/sys/block/{md}/md/{attr}")).ok());
    for a in arrays.iter_mut().filter(|a| a.state != "inactive") {
        a.can_grow_size = growable(a);
    }
    Ok(arrays)
}

/// Each member has at least 2 GiB more than the array uses of it (more than any
/// data offset), so `--grow --size=max` would add space.
fn growable(a: &MdArray) -> bool {
    let read = |p: String| std::fs::read_to_string(p).ok().and_then(|s| s.trim().parse::<u64>().ok());
    let Some(component) = read(format!("/sys/block/{}/md/component_size", a.name)).map(|k| k * 1024) else { return false };
    let active: Vec<u64> = a
        .members
        .iter()
        .filter(|m| m.state.contains("in_sync"))
        .filter_map(|m| read(format!("/sys/class/block/{}/size", m.device)).map(|s| s * 512))
        .collect();
    !active.is_empty() && active.iter().all(|&s| s > component + (2 << 30))
}

/// Parse mdstat. `sysfs(md, attr)` supplies optional sysfs attributes
/// (`array_state`, `dev-<x>/state`) to refine the state from mdstat.
pub fn parse(text: &str, sysfs: impl Fn(&str, &str) -> Option<String>) -> Vec<MdArray> {
    let mut arrays = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let Some((name, rest)) = line.split_once(" : ") else { continue };
        let name = name.trim();
        if !name.starts_with("md") {
            continue;
        }
        let mut words = rest.split_whitespace().peekable();
        let activity = words.next().unwrap_or("").to_string();
        if words.peek() == Some(&"(read-only)") || words.peek() == Some(&"(auto-read-only)") {
            words.next();
        }
        let level = match words.peek() {
            Some(w) if !w.contains('[') => words.next().unwrap().to_string(),
            _ => "unknown".to_string(),
        };
        let members: Vec<MdMember> = words.filter_map(|w| member(name, w, &sysfs)).collect();

        let mut arr = MdArray {
            name: name.to_string(),
            level,
            state: sysfs(name, "array_state").map(|s| s.trim().to_string()).unwrap_or(activity),
            size_bytes: 0,
            raid_disks: members.len() as u32,
            degraded: 0,
            members,
            sync: None,
            mismatch_cnt: sysfs(name, "mismatch_cnt").and_then(|s| s.trim().parse().ok()),
            last_sync_action: sysfs(name, "last_sync_action").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            can_grow_size: false,
        };

        // Continuation lines are indented; stop at the blank line before the next array.
        while let Some(next) = lines.peek() {
            if next.trim().is_empty() || !next.starts_with(char::is_whitespace) {
                break;
            }
            let l = lines.next().unwrap().trim();
            if let Some(blocks) = l.split_whitespace().next().filter(|_| l.contains(" blocks")) {
                arr.size_bytes = blocks.parse::<u64>().unwrap_or(0) * 1024;
                if let Some((total, active)) = disks_counts(l) {
                    arr.raid_disks = total;
                    arr.degraded = total.saturating_sub(active);
                }
            } else if let Some(sync) = sync_line(l) {
                arr.sync = Some(sync);
            }
        }
        // Without sysfs, mdstat can't tell a rebuilding disk from a healthy one. A disk being
        // recovered into the array gets a device number >= raid_disks, so mark those.
        let have_sysfs = sysfs(name, "array_state").is_some();
        if !have_sysfs && arr.degraded > 0 && arr.sync.as_ref().is_some_and(|s| s.action == "recovery") {
            for m in arr.members.iter_mut().filter(|m| m.state == "in_sync" && m.slot >= arr.raid_disks) {
                m.state = "recovering".into();
            }
        }
        arrays.push(arr);
    }
    arrays
}

/// Start or stop a scrub by writing sync_action. The kernel refuses (EBUSY) to
/// start one while a resync/recovery/reshape is running, so check first and say why.
pub async fn sync_action(md: &str, action: proto::RaidAction) -> Result<()> {
    let path = format!("/sys/block/{md}/md/sync_action");
    let current = tokio::fs::read_to_string(&path).await?.trim().to_string();
    let value = match action {
        proto::RaidAction::Check | proto::RaidAction::Repair if current != "idle" => {
            anyhow::bail!("{md} is busy ({current}); wait for it to finish first")
        }
        proto::RaidAction::Check => "check",
        proto::RaidAction::Repair => "repair",
        proto::RaidAction::Stop if current != "check" && current != "repair" => {
            anyhow::bail!("{md} isn't scrubbing ({current}); only a check or repair can be stopped here")
        }
        proto::RaidAction::Stop => "idle",
    };
    tokio::fs::write(&path, value).await?;
    Ok(())
}

fn member(md: &str, word: &str, sysfs: &impl Fn(&str, &str) -> Option<String>) -> Option<MdMember> {
    let (device, rest) = word.split_once('[')?;
    let (slot, flags) = rest.split_once(']')?;
    let state = sysfs(md, &format!("dev-{device}/state"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| {
            match flags {
                "(F)" => "faulty",
                "(S)" => "spare",
                "(W)" => "write_mostly",
                "(R)" => "replacement",
                _ => "in_sync",
            }
            .to_string()
        });
    Some(MdMember { device: device.to_string(), slot: slot.parse().ok()?, state })
}

/// "[3/2]" → (3, 2)
fn disks_counts(line: &str) -> Option<(u32, u32)> {
    line.split_whitespace().find_map(|w| {
        let inner = w.strip_prefix('[')?.strip_suffix(']')?;
        let (a, b) = inner.split_once('/')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    })
}

/// "[=>....]  recovery =  8.5% (…) finish=312.3min speed=190712K/sec"
fn sync_line(line: &str) -> Option<MdSync> {
    const ACTIONS: &[&str] = &["recovery", "resync", "check", "repair", "reshape"];
    let action = ACTIONS.iter().find(|a| line.contains(&format!("{a} =")) || line.contains(&format!("{a}=")))?;
    let after = line.split_once(action)?.1.trim_start_matches([' ', '=']);
    let percent = after.split('%').next().and_then(|p| p.trim().parse().ok()).unwrap_or(0.0);
    let field = |key: &str| line.split_whitespace().find_map(|w| w.strip_prefix(key));
    Some(MdSync {
        action: action.to_string(),
        percent,
        finish_minutes: field("finish=").and_then(|v| v.trim_end_matches("min").parse().ok()),
        speed_kib_s: field("speed=").and_then(|v| v.trim_end_matches("K/sec").parse().ok()),
    })
}

/// Name order with numbers compared by value: md2 < md10 < md127.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    natural_key(a).cmp(&natural_key(b))
}

pub fn natural_key(s: &str) -> (String, u64, String) {
    let i = s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len());
    let n: u64 = s[i..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0);
    (s[..i].to_string(), n, s.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn natural_order() {
        let mut v = vec!["md127", "md10", "md1", "md0", "md2"];
        v.sort_by(|a, b| super::natural_cmp(a, b));
        assert_eq!(v, ["md0", "md1", "md2", "md10", "md127"]);
    }

    use super::*;

    #[test]
    fn parses_sample() {
        let arrays = parse(crate::mock::MDSTAT, |_, _| None);
        assert_eq!(arrays.len(), 3);

        let md0 = &arrays[0];
        assert_eq!(md0.name, "md0");
        assert_eq!(md0.level, "raid5");
        assert_eq!(md0.raid_disks, 4);
        assert_eq!(md0.degraded, 1);
        assert_eq!(md0.size_bytes, 11720655360 * 1024);
        let sync = md0.sync.as_ref().unwrap();
        assert_eq!(sync.action, "recovery");
        assert!((sync.percent - 42.7).abs() < 0.01);
        assert_eq!(sync.speed_kib_s, Some(187340));
        assert_eq!(md0.members.iter().find(|m| m.device == "sde1").unwrap().state, "recovering");

        let md1 = &arrays[1];
        assert_eq!(md1.level, "raid1");
        assert_eq!(md1.degraded, 0);
        assert!(md1.sync.is_none());

        let md127 = &arrays[2];
        assert_eq!(md127.state, "inactive");
        assert_eq!(md127.level, "unknown");
        assert_eq!(md127.members[0].state, "spare");
    }

    #[test]
    fn faulty_flag() {
        let m = member("md0", "sdf1[2](F)", &|_, _| None).unwrap();
        assert_eq!((m.device.as_str(), m.slot, m.state.as_str()), ("sdf1", 2, "faulty"));
    }
}
