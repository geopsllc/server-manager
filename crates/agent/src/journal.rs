//! journalctl with a fixed argv (the unit name is validated by the caller).

use anyhow::{Result, bail};
use proto::JournalLine;
use serde_json::Value;
use tokio::process::Command;

/// journalctl at the lowest CPU and idle I/O priority. Reading a big journal is
/// background work and shouldn't compete with anything the server is doing.
pub fn command() -> Command {
    let mut cmd = Command::new("/usr/bin/journalctl");
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            libc::setpriority(libc::PRIO_PROCESS, 0, 19);
            #[cfg(target_os = "linux")]
            libc::syscall(libc::SYS_ioprio_set, 1 /* IOPRIO_WHO_PROCESS */, 0, 3 << 13 /* IOPRIO_CLASS_IDLE */);
            Ok(())
        });
    }
    cmd
}

pub async fn tail(unit: Option<&str>, lines: u32) -> Result<Vec<JournalLine>> {
    let mut cmd = command();
    cmd.args(["--no-pager", "--output=json", "--lines"]).arg(lines.to_string());
    if let Some(u) = unit {
        cmd.arg("--unit").arg(u);
    }
    let out = cmd.output().await?;
    if !out.status.success() {
        bail!("journalctl failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).lines().filter_map(parse_line).collect())
}

fn parse_line(line: &str) -> Option<JournalLine> {
    let v: Value = serde_json::from_str(line).ok()?;
    let micros: u64 = v.get("__REALTIME_TIMESTAMP")?.as_str()?.parse().ok()?;
    Some(JournalLine {
        timestamp_ms: micros / 1000,
        unit: v.get("_SYSTEMD_UNIT").and_then(Value::as_str).map(str::to_string),
        priority: v.get("PRIORITY").and_then(Value::as_str).and_then(|p| p.parse().ok()).unwrap_or(6),
        message: match v.get("MESSAGE") {
            Some(Value::String(s)) => s.clone(),
            // Non-UTF-8 messages come as a byte array.
            Some(Value::Array(bytes)) => {
                let b: Vec<u8> = bytes.iter().filter_map(|x| x.as_u64().map(|n| n as u8)).collect();
                String::from_utf8_lossy(&b).into_owned()
            }
            _ => String::new(),
        },
    })
}

/// Lines systemd writes about every failure; they say *that* it failed, not *why*.
const GENERIC: &[&str] = &[
    "Failed with result",
    "Main process exited",
    "Control process exited",
    "Failed to start",
    "Failed at step",
    "Starting ",
    "Started ",
    "Stopping ",
    "Stopped ",
    "Consumed ",
    "Scheduled restart job",
    "Deactivated successfully",
    "Start request repeated too quickly",
];

/// The most telling line from the unit's last run: the last non-generic message
/// after the last "Starting …", falling back to systemd's own exit line.
pub fn failure_reason(lines: &[JournalLine]) -> Option<String> {
    let start = lines.iter().rposition(|l| l.message.starts_with("Starting ")).unwrap_or(0);
    let run = &lines[start..];
    let specific = run.iter().rev().find(|l| {
        let m = l.message.trim();
        !m.is_empty() && !GENERIC.iter().any(|g| m.contains(g))
    });
    let fallback = || run.iter().rev().find(|l| l.message.contains("process exited") || l.message.contains("Failed with result"));
    specific.or_else(fallback).map(|l| {
        // Drop the "unit.service: " prefix systemd adds.
        let m = l.message.trim();
        let m = m.split_once(".service: ").map(|(_, r)| r).unwrap_or(m);
        m.chars().take(300).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(m: &str) -> JournalLine {
        JournalLine { timestamp_ms: 0, unit: None, priority: 6, message: m.into() }
    }

    #[test]
    fn picks_specific_reason() {
        let lines = [
            l("Starting librenms-scheduler.service - LibreNMS Scheduler..."),
            l("librenms-scheduler.service: Failed to determine credentials for user 'librenms': Unknown user"),
            l("librenms-scheduler.service: Failed at step USER spawning /usr/bin/env: Invalid argument"),
            l("librenms-scheduler.service: Main process exited, code=exited, status=217/USER"),
            l("librenms-scheduler.service: Failed with result 'exit-code'."),
            l("Failed to start librenms-scheduler.service - LibreNMS Scheduler."),
        ];
        assert_eq!(failure_reason(&lines).unwrap(), "Failed to determine credentials for user 'librenms': Unknown user");

        let lines = [
            l("Starting pmcd.service - LSB: Control pmcd..."),
            l("/etc/init.d/pmcd: 45: .: cannot open /usr/share/pcp/lib/rc-proc.sh: No such file"),
            l("pmcd.service: Control process exited, code=exited, status=2/INVALIDARGUMENT"),
            l("pmcd.service: Failed with result 'exit-code'."),
        ];
        assert!(failure_reason(&lines).unwrap().contains("rc-proc.sh: No such file"));

        let lines = [l("Starting x.service..."), l("x.service: Main process exited, code=exited, status=1/FAILURE")];
        assert_eq!(failure_reason(&lines).unwrap(), "Main process exited, code=exited, status=1/FAILURE");
    }
}
