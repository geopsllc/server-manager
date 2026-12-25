//! ark-gateway, the indexer that feeds explorers and wallets from the local node: one system
//! service per server, for Mainsail or for ARK Core v3, shown on that chain's page. Its own
//! commands say how it is and control it, the same for both.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Result, bail};
use proto::{MsGateway, MsGatewayStatus, SoftwareJob};
use serde::{Deserialize, Serialize};

use crate::iceroot::{now, output, strip_ansi};
use crate::mainsail::State;
use crate::software;

pub const BIN: &str = "/usr/local/bin/ark-gateway";
pub const UNIT: &str = "ark-gateway.service";
const CONFIG: &str = "/etc/ark-gateway.toml";
/// One block time.
const STATUS_EVERY: Duration = Duration::from_secs(8);
/// GitHub allows 60 requests an hour per address.
const UPDATE_EVERY: Duration = Duration::from_secs(1800);
const ACTIONS: &[&str] = &["start", "stop", "restart", "update"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Update {
    installed: String,
    latest: String,
    newer: bool,
    at: i64,
    error: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Chain {
    Mainsail,
    Core,
}

/// The chain a config is for: Core's names the relay's `api`, Mainsail's `rpc` and `rest`.
fn chain(config: &str) -> Chain {
    let top = config.lines().map(str::trim).take_while(|l| !l.starts_with('['));
    if top.filter_map(|l| l.split_once('=')).any(|(k, _)| k.trim() == "api") { Chain::Core } else { Chain::Mainsail }
}

/// Is it on this server, for this chain?
pub fn here(c: Chain) -> bool {
    Path::new(BIN).is_file() && chain(&std::fs::read_to_string(CONFIG).unwrap_or_default()) == c
}

/// What it says is wrong, for its node's health: a warning while it serves, else a failure.
pub fn check(g: &MsGateway) -> Option<(&'static str, String)> {
    if g.updating {
        return None;
    }
    let p = g.status.as_ref().map_or(Some(&g.error), |s| s.problems.first())?;
    Some((if g.status.as_ref().is_some_and(|s| s.ok) { "warn" } else { "fail" }, format!("ark-gateway: {p}")))
}

pub fn action_ok(a: &str) -> bool {
    ACTIONS.contains(&a)
}

pub fn title(action: &str) -> String {
    let (first, rest) = action.split_at(1);
    format!("{}{rest} ark-gateway", first.to_uppercase())
}

/// Is this software job one of the gateway's?
pub fn is_job(j: &SoftwareJob) -> bool {
    j.title.ends_with(" ark-gateway")
}

fn last_line(b: &[u8]) -> String {
    strip_ansi(&String::from_utf8_lossy(b)).lines().rfind(|l| !l.trim().is_empty()).unwrap_or("no answer").trim().to_string()
}

/// The report on stdout counts whatever the exit code: 1 only says it's down or behind.
fn parse(stdout: &[u8], stderr: &[u8]) -> (Option<MsGatewayStatus>, String) {
    match serde_json::from_slice(stdout) {
        Ok(s) => (Some(s), String::new()),
        Err(_) if stdout.trim_ascii().is_empty() => (None, last_line(stderr)),
        Err(e) => (None, format!("couldn't read ark-gateway's status: {e}")),
    }
}

/// None where it isn't installed for this chain. `busy`: one of its jobs runs.
pub fn read(st: &'static State, c: Chain, busy: bool) -> Option<MsGateway> {
    if !here(c) {
        return None;
    }
    // While a job changes it and once right after, it's read on every look.
    let changing = st.gateway_busy.swap(busy, Ordering::Relaxed) || busy;
    let every = if changing { Duration::ZERO } else { STATUS_EVERY };
    let mut g = MsGateway::default();
    let r: Option<(Option<MsGatewayStatus>, String)> = st.bg("gateway".into(), every, async {
        let mut c = std::process::Command::new(BIN);
        c.args(["status", "--json"]);
        match output(c, Duration::from_secs(15)).await {
            Ok(o) => parse(&o.stdout, &o.stderr),
            Err(e) => (None, format!("{e:#}")),
        }
    });
    if let Some((s, e)) = r {
        (g.status, g.error) = (s, e);
    }
    g.updating = changing || st.old("gateway", STATUS_EVERY);
    let u: Option<Update> = st.bg("gateway-update".into(), UPDATE_EVERY, async {
        let mut c = std::process::Command::new(BIN);
        c.args(["update", "--check", "--json"]);
        let u = match output(c, Duration::from_secs(40)).await {
            Ok(o) => serde_json::from_slice(&o.stdout).unwrap_or_else(|_| Update { error: last_line(&o.stderr), ..Default::default() }),
            Err(e) => Update { error: format!("{e:#}"), ..Default::default() },
        };
        Update { at: now(), ..u }
    });
    if let Some(u) = u {
        // A check from before an update says nothing about the version installed since.
        g.update = u.newer && g.status.as_ref().is_some_and(|s| s.installed == u.installed);
        (g.latest, g.update_at, g.update_error) = (u.latest, u.at, u.error);
    }
    Some(g)
}

/// Run one of its commands as root, as the software job. Start and restart wait until it
/// serves; an update keeps config and data, and is undone when it doesn't get healthy.
pub async fn run(sw: &'static software::State, mock: bool, action: &str) -> Result<String> {
    if !action_ok(action) {
        bail!("not a command this page runs: {action}");
    }
    if !mock && !Path::new(BIN).is_file() {
        bail!("ark-gateway isn't installed");
    }
    software::start(sw, &title(action), vec![vec![BIN.into(), action.into()]]).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reports() {
        let up = br#"{"ok":true,"problems":["the last block was polled, not pushed by the node"],"version":"0.1.2","installed":"0.1.2","listen":"127.0.0.1:8470",
            "service":{"state":"active","started":1798159225719,"restarts":0,"memory_bytes":13783040},
            "block":{"number":25882114,"age_s":5,"lag_ms":473,"round":1960},"node":{"ok":true,"block":25882114},
            "source":{"last":"rpc","webhooks":true,"pushed":124,"polled":1},
            "history":{"from":25779484,"since":1797335274576,"keep_days":30,"db_bytes":89358336},
            "streams":{"open":2,"peak":20,"max":250},
            "recent":[{"number":25882114,"at":1798160214736,"proposer":"0x56","username":null,"transactions":0}]}"#;
        let (s, e) = parse(up, b"");
        let s = s.unwrap();
        assert_eq!((e.as_str(), s.ok, s.problems.len(), s.block.lag_ms, s.streams.max, s.recent[0].number), ("", true, 1, Some(473), Some(250), Some(25882114)));
        // Stopped: a whole report, nearly all null.
        let down = br#"{"ok":false,"problems":["the service is inactive"],"version":null,"installed":"0.1.2","listen":"127.0.0.1:8470",
            "service":{"state":"inactive","started":null,"restarts":0,"memory_bytes":null},
            "block":{"number":null,"age_s":null,"lag_ms":null,"round":null},"node":{"ok":false,"block":null},
            "source":{"last":null,"webhooks":true,"pushed":null,"polled":null},
            "history":{"from":null,"since":null,"keep_days":30,"db_bytes":null},
            "streams":{"open":null,"peak":null,"max":null},"recent":[]}"#;
        let s = parse(down, b"").0.unwrap();
        assert_eq!((s.ok, s.version, s.service.state.as_str(), s.block.number), (false, None, "inactive", None));
        assert_eq!(parse(b"", b"error: bad config\n"), (None, "error: bad config".into()));
        assert!(parse(b"what", b"").1.starts_with("couldn't read"));
        // A real one, when given: SM_GATEWAY_JSON=path cargo test status_reports
        if let Ok(p) = std::env::var("SM_GATEWAY_JSON") {
            let s = parse(&std::fs::read(p).unwrap(), b"").0.unwrap();
            assert!(s.block.number.is_some() && s.streams.max.is_some() && s.history.since.is_some() && !s.recent.is_empty());
        }
    }

    #[test]
    fn chain_of_a_config() {
        assert_eq!(chain("# api = x\nlisten = \"127.0.0.1:8470\"\napi = \"http://127.0.0.1:4003/api\"\n[webhook]\nnode = \"x\"\n"), Chain::Core);
        assert_eq!(chain("rpc = \"http://127.0.0.1:4008\"\nrest = \"http://127.0.0.1:4003/api\"\n[webhook]\napi = \"x\"\n"), Chain::Mainsail);
        assert_eq!(chain(""), Chain::Mainsail);
    }

    #[test]
    fn commands() {
        assert_eq!(title("restart"), "Restart ark-gateway");
        assert!(action_ok("update") && !action_ok("run") && !action_ok("--version"));
        assert!(is_job(&SoftwareJob { title: title("stop"), ..Default::default() }));
    }
}
