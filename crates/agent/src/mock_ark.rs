//! An ARK Core v3 mainnet validator with core-control and core3-tbw, for the preview.
//! SM_MOCK_NO_C3TBW: core3-tbw isn't installed.
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use proto::{ArkNode, ArkOverview, C3Block, C3Run, C3Tbw, C3TbwConfig, C3TbwStatus, C3Voter, IceVersion, MsCheck, MsConsensus, MsProcess, MsUpdates, MsValidator, SoftwareJob};

use crate::ark::{State, title};

const STEP_SECS: f32 = 1.2;
const KEY: &str = "02c1e3f7a1b2d4e6f8091a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f70";

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn ran(st: &State, args: &[&str]) -> bool {
    st.mock_ran.lock().unwrap().iter().any(|a| a.iter().map(String::as_str).eq(args.iter().copied())) && !st.mock_jobs.lock().unwrap().values().any(|(t, _, a)| a.iter().map(String::as_str).eq(args.iter().copied()) && t.elapsed().as_secs_f32() < script(a).len() as f32 * STEP_SECS)
}

/// The last start/stop/restart of `what` (relay, forger, or a tbw action) has it stopped.
fn stopped(st: &State, what: &str) -> bool {
    let ran = st.mock_ran.lock().unwrap();
    let last = ran.iter().rev().find(|a| a.len() == 2 && ["start", "stop", "restart"].contains(&a[0].as_str()) && (a[1] == what || a[1] == "all"));
    last.is_some_and(|a| a[0] == "stop")
}

fn proc(status_ok: bool, pid: u32, since: i64, mem: u64, cpu: f32, version: &str) -> MsProcess {
    MsProcess { status: if status_ok { "online" } else { "stopped" }.into(), pid: if status_ok { pid } else { 0 }, since, restarts: 0, memory: if status_ok { mem } else { 0 }, cpu: if status_ok { cpu } else { 0.0 }, version: version.into() }
}

pub fn overview(st: &State, job: Option<SoftwareJob>) -> ArkOverview {
    let t = now();
    // ARK forges a block every 8 s.
    let height = 38_132_867 + ((t - 1_797_440_000).max(0) / 8) as u64;
    let core = if ran(st, &["update", "core"]) { "3.9.2" } else { "3.9.1" };
    let tool = if ran(st, &["update", "self"]) { "4.5 (476d92c)" } else { "4.4 (b261335)" };
    let v = |installed: &str, available: &str| IceVersion { installed: installed.into(), available: available.into(), state: if installed == available { "current" } else { "update" }.into(), note: String::new() };
    let secret = !ran(st, &["secret-clear"]) || ran(st, &["secret-set"]);
    let relay_on = !stopped(st, "relay");
    let forger_on = !stopped(st, "forger") && secret;
    let tbw = tbw(st, t, height);
    let names = st.mock_names.lock().unwrap().clone();
    let (vname, source) = if secret {
        ("lighthouse".to_string(), "node")
    } else if tbw.is_some() {
        ("lighthouse".to_string(), "core3-tbw")
    } else {
        (names.get("alice").cloned().unwrap_or_default(), if names.contains_key("alice") { "page" } else { "" })
    };
    let last_at = t - 190;
    let mut n = ArkNode {
        user: "alice".into(),
        network: "mainnet".into(),
        tool: true,
        tool_version: tool.split(' ').next().unwrap_or("").into(),
        tool_branch: "ark-mainnet".into(),
        core_version: core.into(),
        pm2: true,
        relay: Some(MsProcess { restarts: 1, ..proc(relay_on, 1_204_331, t - 6 * 86_400 - 4100, 1_288_490_188, 3.4, core) }),
        forger: Some(proc(forger_on, 1_204_402, t - 6 * 86_400 - 4060, 236_978_176, 0.3, core)),
        checking: false,
        height: relay_on.then_some(height),
        synced: relay_on.then_some(true),
        height_error: if relay_on { String::new() } else { "the relay's API on port 4003 doesn't answer: Connection refused".into() },
        net_height: Some(height),
        p2p_port: 4001,
        api_port: 4003,
        peers_in: 38,
        peers_out: 12,
        secret,
        node_key: if secret { KEY.into() } else { String::new() },
        data_size: Some(71_403_520_819),
        disk_free: 148_000_000_000,
        disk_total: 245_000_000_000,
        validator_name: vname.clone(),
        validator_source: source.into(),
        validator: (!vname.is_empty()).then(|| MsValidator {
            name: vname.clone(),
            address: "AXkT1hLKqtEbFq9pbZpWm2XkqS7yEU8Wq3".into(),
            public_key: KEY.into(),
            rank: Some(23),
            resigned: false,
            votes: "213874553219881".into(),
            balance: "1873266541203".into(),
            forged: "18304712250000".into(),
            voters: 412,
            produced: 91_234,
            last_block: Some(height - 23),
            last_block_at: Some(last_at * 1000),
            active: 51,
        }),
        validator_error: String::new(),
        updates: Some(MsUpdates { tool: v(tool, "4.5 (476d92c)"), core: v(core, "3.9.2"), at: t - 600, error: String::new() }),
        tbw_mismatch: String::new(),
        consensus: Some(MsConsensus {
            round: (height - 1) / 51 + 1,
            round_block: ((height - 1) % 51 + 1) as u32,
            round_size: 51,
            blocks: 100,
            first_try: 97,
            missed: 3,
            block_time_ms: 8_240,
            in_round: (!vname.is_empty()).then_some(true),
            produced: if vname.is_empty() { 0 } else { 2 },
            error: String::new(),
        }),
        checks: vec![],
        updating: vec![],
    };
    n.checks = if !relay_on {
        vec![MsCheck { level: "fail".into(), text: "the relay is stopped in pm2".into() }]
    } else if !secret {
        vec![MsCheck { level: "fail".into(), text: "active validator, but no forging passphrase is set: it can't forge".into() }]
    } else if !forger_on {
        vec![MsCheck { level: "fail".into(), text: "the forger is stopped in pm2: no blocks are forged".into() }]
    } else if tbw.as_ref().is_some_and(|t| t.pay.as_ref().is_some_and(|p| p.status != "online")) {
        vec![MsCheck { level: "warn".into(), text: "core3-tbw's pay is stopped in pm2: payouts aren't sent".into() }]
    } else {
        vec![MsCheck { level: "ok".into(), text: "Core is online and in sync".into() }]
    };
    let mut g = crate::mock_mainsail::gateway(&st.mock_ran.lock().unwrap(), t, height, job.as_ref().is_some_and(|j| j.running));
    if let Some(s) = &mut g.status {
        s.block.round = s.block.round.map(|_| (height - 1) / 51 + 1);
        for b in &mut s.recent {
            b.proposer = Some(KEY.into());
        }
    }
    ArkOverview { accounts: vec!["alice".into(), "bob".into()], nodes: vec![n], jobs: jobs(st), tbw: tbw.into_iter().collect(), gateway: Some(g), job }
}

fn tbw(st: &State, t: i64, height: u64) -> Option<C3Tbw> {
    if std::env::var_os("SM_MOCK_NO_C3TBW").is_some() {
        return None;
    }
    let stopped = st.mock_ran.lock().unwrap().iter().rev().find(|a| a.first().is_some_and(|c| c == "tbw") && ["start", "stop", "restart"].contains(&a[1].as_str())).is_some_and(|a| a[1] == "stop");
    let ms = t * 1000;
    let bh = |k: i64| height as i64 - 23 - k * 51;
    let reward = "200000000";
    let processed = 9_874;
    let status = C3TbwStatus {
        stored: processed + 1,
        processed,
        since_height: Some(32_600_112),
        last_height: Some(bh(0)),
        last_at: Some(ms - 190_000),
        recent: (0..5).map(|k| C3Block { height: bh(k), at: ms - 190_000 - k * 408_000, reward: reward.into(), fee: if k == 1 { "1243000".into() } else if k == 3 { "300000".into() } else { "0".into() }, processed: k > 0 }).collect(),
        voters: 412,
        voters_unpaid: 389,
        unpaid: "15983104411".into(),
        paid: "1611320557102".into(),
        keep_unpaid: "1880126201".into(),
        keep_paid: "179043115921".into(),
        top: vec![
            C3Voter { address: "AQr6PdVrWXEJkNtGxwRK4zKHg8b3G7aE1M".into(), unpaid: "4102255870".into(), paid: "411993021876".into(), share: 90.0 },
            C3Voter { address: "AVbsN3yDx8hp2nGwF7rTe5YqK1mLc9Uo4Z".into(), unpaid: "2311045120".into(), paid: "233160012004".into(), share: 90.0 },
            C3Voter { address: "ALm8tW2qRk5vXz3hN9pB7cJ4eY6dGf1sQa".into(), unpaid: "1488230711".into(), paid: "150118302775".into(), share: 90.0 },
            C3Voter { address: "AJd5Yh7kQw2xLp9rT3vN6mB8cF4gZs1eUo".into(), unpaid: "902114338".into(), paid: "90044120117".into(), share: 95.0 },
            C3Voter { address: "AZp3Kc8vN1wQr6tY9hL2mX5bG7dF4sJe0u".into(), unpaid: "644870021".into(), paid: "64002135880".into(), share: 90.0 },
        ],
        staged: 0,
        staged_total: "0".into(),
        runs: (0..5).map(|k| C3Run { at: ms - 46_000_000 - k * 86_100_000, payments: 391 - k, txs: 3, total: if k == 2 { "19870114522".into() } else { "19771201311".into() }, kept: "1977120131".into() }).collect(),
        run_count: 46,
        tx_total: "1790363673023".into(),
    };
    let up = |on: bool, pid: u32| MsProcess { status: if on { "online" } else { "stopped" }.into(), pid: if on { pid } else { 0 }, since: t - 6 * 86_400, restarts: 0, memory: if on { 41_000_000 } else { 0 }, cpu: if on { 0.1 } else { 0.0 }, version: "1.0.1".into() };
    Some(C3Tbw {
        updating: false,
        paid_updating: false,
        user: "alice".into(),
        dir: "~/core3-tbw".into(),
        tbw: Some(up(!stopped, 1_204_510)),
        pay: Some(up(!stopped, 1_204_511)),
        config: Some(C3TbwConfig {
            network: "ark_mainnet".into(),
            delegate: "lighthouse".into(),
            message: "lighthouse - thanks for voting".into(),
            voter_share: "90".into(),
            voter_cap: "200000".into(),
            voter_min: "10".into(),
            whitelist: false,
            blacklist: true,
            interval: 211,
            multi: true,
            keep: vec![("10".into(), "AXkT1hLKqtEbFq9pbZpWm2XkqS7yEU8Wq3".into())],
            donate: None,
            exchange: false,
            start_block: 0,
            passphrase: true,
        }),
        status: Some(status),
        paid: Some(mock_paid(t)),
        paid_error: String::new(),
        read_at: t - 12,
        error: String::new(),
    })
}

/// 30 daily payout runs of two multipayments (64 + 44 payments): 107 voters and the keep.
fn mock_paid(t: i64) -> proto::C3Paid {
    let keep = "AXkT1hLKqtEbFq9pbZpWm2XkqS7yEU8Wq3";
    let mut txs = vec![];
    for d in 0..30i64 {
        let at = t - 40_000 - d * 86_100;
        let mut pays: Vec<serde_json::Value> = (0..107u64).map(|i| serde_json::json!({"recipientId": format!("AV{:0>32}", i * 7919 % 100_000), "amount": (2_400_000_000u64 / (i + 1) + 1_000_000).to_string()})).collect();
        pays.push(serde_json::json!({"recipientId": keep, "amount": "2210000000"}));
        let rest = pays.split_off(64);
        txs.push(serde_json::json!({"type": 6, "typeGroup": 1, "timestamp": {"unix": at + 8}, "asset": {"payments": rest}}));
        txs.push(serde_json::json!({"type": 6, "typeGroup": 1, "timestamp": {"unix": at}, "asset": {"payments": pays}}));
    }
    crate::ark::paid_from(&txs, "lighthouse - thanks for voting", &[keep.into()], t - 30 * 86_400)
}

fn script(args: &[String]) -> Vec<(&'static str, &'static str)> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["update", "core"] => vec![("ccontrol update core", "⠋ Updating Core"), ("", "✔ Updating Core (1m 12s)\n✔ Restarting Core (0m 6s)\nAll Done!")],
        ["update", "self"] => vec![("ccontrol update self", "Updating b261335..476d92c\nFast-forward\n functions.sh | 14 +++++++++-----")],
        ["update", "check"] => vec![("ccontrol update check", "core-control v4.4 hash: b261335 status: stale\n\nark-core v3.9.1 remote: v3.9.2 status: stale")],
        ["status", _] => vec![("ccontrol status all", "ark-core v3.9.1 relay: online forger: online")],
        ["logs"] => vec![("The last 100 lines of pm2's ark-relay log", "[2026-12-16 10:00:01.120] INFO : Received 1 transaction from 198.51.100.24"), ("The last 100 lines of pm2's ark-forger log", "[2026-12-16 09:59:12.441] INFO : Forged new block 1a2b3c4d by validator: lighthouse")],
        ["secret-set"] => vec![("ccontrol secret set - (the passphrase comes on stdin)", "All Done!\nThe forger uses it once it restarts: restart the forger when it suits you.")],
        ["secret-clear"] => vec![("ccontrol secret clear", "All Done!")],
        ["restart", "safe"] => vec![("ccontrol restart safe", "  Next slot: 14:32:08, in 9m 12s\n✔ Gap found (0m 3s)\n✔ Restarting Core (0m 6s)\n✔ Forging again (5m 21s)\nAll Done!")],
        ["start" | "restart" | "stop", _] => vec![("ccontrol", "All Done!")],
        ["tbw", _] => vec![("pm2 tbw pay", "[PM2] Applying action on app [tbw](ids: [ 3 ])\n[PM2] [tbw](3) ✓\n[PM2] [pay](4) ✓")],
        _ => vec![("ccontrol", "All Done!")],
    }
}

pub fn start_job(st: &State, user: &str, args: Vec<String>) -> Result<String> {
    let mut jobs = st.mock_jobs.lock().unwrap();
    if let Some((t, _, a)) = jobs.get(user)
        && t.elapsed().as_secs_f32() < script(a).len() as f32 * STEP_SECS
    {
        bail!("another job is still running for {user}");
    }
    st.mock_ran.lock().unwrap().push(args.clone());
    let t = title(&args);
    jobs.insert(user.to_string(), (Instant::now(), now(), args));
    Ok(format!("{t}…"))
}

/// What a job has printed so far, and whether it's still running.
fn text_of(secs: f32, args: &[String]) -> (String, bool) {
    let steps = script(args);
    let shown = ((secs / STEP_SECS) as usize + 1).min(steps.len());
    let running = secs < steps.len() as f32 * STEP_SECS;
    let mut text = format!("@@title {}\n", std::iter::once(title(args)).chain(args.iter().cloned()).collect::<Vec<_>>().join("\t"));
    for (i, (step, out)) in steps.iter().take(shown).enumerate() {
        if !step.is_empty() {
            text += &format!("\x1b[38;2;115;191;255m==>\x1b[0m {step}\r\n");
        }
        if i + 1 < shown || !running {
            text += &format!("{}\r\n", out.replace('\n', "\r\n"));
        }
    }
    if !running {
        text += "@@exit 0\n";
    }
    (text, running)
}

pub fn job_text(st: &State, user: &str) -> Option<String> {
    st.mock_jobs.lock().unwrap().get(user).map(|(t, _, args)| text_of(t.elapsed().as_secs_f32(), args).0)
}

fn jobs(st: &State) -> Vec<proto::IceJob> {
    st.mock_jobs
        .lock()
        .unwrap()
        .iter()
        .map(|(user, (t, started, args))| {
            let (text, running) = text_of(t.elapsed().as_secs_f32(), args);
            crate::iceroot::parse_job(user, "ark", &text, running, *started)
        })
        .collect()
}

// ---------- logs ----------

const LINE_MS: i64 = 1500;

/// A line every 1.5 s: the relay mostly, the forger and core3-tbw now and then.
pub fn logs(sources: &[&str], cursor: &str, lines: u32) -> (Vec<proto::IceLogLine>, String) {
    let end = now() * 1000 / LINE_MS;
    let from = cursor.parse::<i64>().map(|c| c / LINE_MS + 1).unwrap_or(end - lines.clamp(1, 2000) as i64);
    let mut out = vec![];
    for k in from..=end {
        let h = 38_132_867 + (k * LINE_MS / 1000 - 1_797_440_000).max(0) / 8;
        let (src, msg) = match k % 11 {
            0 => ("forger", format!("INFO : Forged new block for validator lighthouse at height {h}")),
            3 if k % 44 == 3 => ("tbw", format!("Processed block in 0.4120 seconds (height {h})")),
            7 if k % 66 == 7 => ("errors", "WARN : Peer 203.0.113.7 disconnected: timeout".to_string()),
            9 if k % 99 == 9 => ("pay", "End Script - Looping".to_string()),
            4 => ("ark-gateway", format!("block {h} pushed, 0 transactions")),
            1 | 5 => ("relay", format!("INFO : Received 1 transaction from 198.51.100.{}", 10 + k % 40)),
            _ => ("relay", format!("INFO : Downloaded 1 new block accounting for a total of 1 transaction ({h})")),
        };
        if sources.contains(&src) {
            out.push(proto::IceLogLine { t: k * LINE_MS, role: src.into(), msg });
        }
    }
    (out, (end * LINE_MS).to_string())
}
