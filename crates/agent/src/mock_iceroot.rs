//! A Heartwood relay and forger on one box, for the preview.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};
use proto::{
    IceChain, IceDoctor, IceLogLine, IceNode, IceOverview, IceTbw, IceTbwBlock, IceTbwBlocks, IceTbwCheck, IceTbwIndexed, IceTbwInterval, IceTbwPaid, IceTbwPayout, IceTbwStatus, IceTbwTerms, IceTbwValidator, IceUnit,
    IceUpdates, IceValidator, IceVersion, SoftwareJob,
};

use crate::iceroot::State;

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Has a job with these arguments run to its end?
fn ran(st: &State, args: &[&str]) -> bool {
    st.mock_ran.lock().unwrap().iter().any(|(t, a)| a.iter().map(String::as_str).eq(args.iter().copied()) && t.elapsed().as_secs_f32() >= script(a).len() as f32 * STEP_SECS)
}

/// root-control and Heartwood: both have an update until the page runs it.
fn updates(st: &State, t: i64) -> IceUpdates {
    let v = |installed: &str, available: &str| IceVersion {
        installed: installed.into(),
        available: available.into(),
        state: if installed == available { "current" } else { "update" }.into(),
        note: String::new(),
    };
    let tool = if ran(st, &["update", "self"]) { "0.1.1 (7c41d2e)" } else { "0.1.0 (0f96bed)" };
    let hw = if ran(st, &["update", "core"]) { "v0.1.0-testnet.4" } else { "v0.1.0-testnet.3" };
    IceUpdates { at: t - 300, tool: v(tool, "0.1.1 (7c41d2e)"), heartwood: v(hw, "v0.1.0-testnet.4"), error: String::new() }
}

pub fn overview(st: &State, job: Option<SoftwareJob>) -> IceOverview {
    let t = now();
    // Blocks every 8 s; height moves with the clock so the page looks live.
    let height = 1 + ((t - 1_796_000_000).max(0) / 8) as u64;
    let unit = |role: &str, since: i64| IceUnit {
        role: role.into(),
        unit: format!("heartwood-testnet-{role}.service"),
        active: "active".into(),
        sub: "running".into(),
        since,
        restarts: 0,
        enabled: "enabled".into(),
    };
    IceOverview {
        networks: vec!["testnet".into()],
        accounts: vec!["node".into(), "alice".into()],
        missing_tools: vec![],
        job,
        jobs: jobs(st),
        tbw: vec![tbw(t, height)],
        tool_users: vec!["node".into()],
        nodes: vec![IceNode {
            user: "node".into(),
            network: "testnet".into(),
            role: "relay".into(),
            address: "tice1qqnxgevx357qskgfqe9w93wpagn5y7um0ftw2u3tzxmxmhvlwl2qccnmc5".into(),
            binary: true,
            version: "4.3.1-heartwood.0.1.0".into(),
            linger: true,
            node_key: true,
            consensus_key: true,
            forger_config: true,
            signing_record: "signed".into(),
            units: vec![unit("relay", t - 3 * 86400 - 4100), unit("forger", t - 2 * 86400 - 600)],
            chain: Some(IceChain {
                height,
                target: height,
                stage: "idle".into(),
                synced: true,
                finalized: height.saturating_sub(2),
                round: 1 + height / 53,
                seats: 53,
                chain_id: 17668,
                genesis_ok: true,
                block_time: t - (t % 8),
                software_version: "4.3.1-heartwood.0.1.0".into(),
                protocol_version: 2,
            }),
            chain_error: String::new(),
            peers_in: 9,
            peers_out: 8,
            cpu: 1.4 + (t % 5) as f32 / 10.0,
            mem: 612 << 20,
            data_size: Some(3_400 << 20),
            disk_free: 180 << 30,
            disk_total: 250 << 30,
            validator: Some(IceValidator {
                name: "frostbyte".into(),
                status: "active".into(),
                rank: 17,
                seated: true,
                eligible: Some(true),
                jailed: None,
                vote_weight: "1250000000000000000000000".into(),
                voters: 42,
                registration_height: 1180,
                consensus_key: "a73e00aeebb4a541ef201eda8b66a98b08dbf7c615b0b0621e67cee3d2211ee1".into(),
                key_match: Some(true),
                produced_30d: Some(1204),
                missed_30d: Some(3),
                reliability_note: String::new(),
            }),
            validator_error: String::new(),
            doctor: Some(IceDoctor { at: t - 240, code: 1, summary: "19 pass, 1 warn, 0 fail; hidden: host.resources".into(), lines: vec!["WARN  clock.sync  The clock is 310 ms from network time.".into()] }),
            forger_relays: vec!["127.0.0.1:17668".into()],
            firewall: "open".into(),
            p2p_port: 17668,
            tool: if ran(st, &["update", "self"]) { "0.1.1" } else { "0.1.0" }.into(),
            updates: Some(updates(st, t)),
        }],
    }
}

// ---------- jobs ----------

const STEP_SECS: f32 = 1.5;

/// The steps a command walks through, with a line of output for each.
fn script(args: &[String]) -> Vec<(&'static str, &'static str)> {
    if args.first().is_some_and(|a| a == "tool-install") {
        let mut v = vec![
            ("Cloning https://github.com/geopsllc/root-control into ~/root-control", "Cloning into '/home/alice/root-control'..."),
            ("Adding the rcontrol alias and tab completion to ~/.bashrc", "added the rcontrol alias and tab completion to ~/.bashrc"),
        ];
        v.extend(if args.len() > 1 { script(&args[1..]) } else { vec![("Version", "root-control 0.1.1")] });
        return v;
    }
    match args.first().map(String::as_str).unwrap_or("") {
        "update" => match args.get(1).map(String::as_str) {
            Some("self") => vec![("Update root-control", "updated 0f96bed -> 7c41d2e\n    7c41d2e status: show the doctor's hidden checks")],
            Some("core") => vec![
                ("Downloading the release", "signature and hashes good"),
                ("Stopping the forger", "stopped"),
                ("Stopping the relay", "stopped"),
                ("Replacing the binary", "v0.1.0-testnet.4"),
                ("Starting the relay", "running"),
                ("Waiting for sync", "synced"),
                ("Starting the forger", "running"),
            ],
            _ => vec![("Versions (testnet)", "    root-control  installed 0.1.0 (0f96bed)        available 0.1.1 (7c41d2e)        update available: root-control update self\n    heartwood     installed v0.1.0-testnet.3       available v0.1.0-testnet.4       update available: root-control update core")],
        },
        "install-relay" => vec![
            ("Checking the host", "x86-64, systemd 257, curl jq gpg tar present"),
            ("Downloading v0.1.0-testnet.1", "SHA256SUMS signature good; archive hashes match"),
            ("Installing the binary", "~/.local/bin/heartwood: features: none"),
            ("Publishing the config", "heartwood config publish --network testnet"),
            ("Writing the join bundle and seeds", "exceptions.json is {}; 3 seeds"),
            ("Creating the node key", "passphrase file 0600"),
            ("Installing the relay service", "heartwood-testnet-relay.service enabled"),
            ("Waiting for the API", "genesis and chain id match"),
        ],
        "install-forger-host" => vec![
            ("Checking the host", "x86-64, systemd 257"),
            ("Downloading v0.1.0-testnet.1", "signature and hashes good"),
            ("Installing the binary", "features: none"),
            ("Publishing the config", "heartwood config publish --network testnet"),
        ],
        "consensus-key" => vec![("Creating the consensus key", "passphrase file 0600"), ("Checking the key", "consensus-1.key written, 0600")],
        "configure-forger" => vec![("Writing validators.json", "key id matches the registered consensus key"), ("Pointing the forger at its relays", "127.0.0.1:17668")],
        "forger-first-start" => vec![("Checking the registration", "validator is registered"), ("Starting heartwood-testnet-forger-first.service", "running")],
        "forger-enable" => vec![("Stopping the first-start unit", "stopped"), ("Installing the forger service", "heartwood-testnet-forger.service enabled")],
        "doctor" => vec![("Running heartwood doctor", "ok   host.resources\nok   keys.perms\nok   peers.reachable\nSummary: 18 ok, 0 warn, 0 fail")],
        "check" => vec![("Checking the host", "all tools present"), ("Checking the network", "seeds reachable")],
        "start" | "stop" | "restart" => vec![("Relay", "done"), ("Forger", "done")],
        "backup" => vec![("Writing the archive", "~/heartwood-backups/heartwood-testnet-backup.tar.gz (0600)")],
        "keys" => vec![("Listing the keys", "node.key, consensus-1.key\nscp lines: see the output")],
        "node-id" => vec![("Reading the node id", "12D3KooWExampleNodeId")],
        _ => vec![("Running", "done")],
    }
}

pub fn start_job(st: &State, user: &str, network: &str, args: Vec<String>, title: &str) -> Result<String> {
    let mut jobs = st.mock_jobs.lock().unwrap();
    let key = format!("{user}/{network}");
    if let Some((t, _, a)) = jobs.get(&key) {
        if t.elapsed().as_secs_f32() < script(a).len() as f32 * STEP_SECS {
            bail!("another job is still running for {user} on {network}");
        }
    }
    st.mock_ran.lock().unwrap().push((Instant::now(), args.clone()));
    jobs.insert(key, (Instant::now(), now(), args));
    Ok(format!("{title}…"))
}

fn jobs(st: &State) -> Vec<proto::IceJob> {
    st.mock_jobs
        .lock()
        .unwrap()
        .iter()
        .map(|(key, (t, started, args))| {
            let (user, net) = key.split_once('/').unwrap_or((key, ""));
            let steps = script(args);
            let shown = ((t.elapsed().as_secs_f32() / STEP_SECS) as usize + 1).min(steps.len());
            let running = t.elapsed().as_secs_f32() < steps.len() as f32 * STEP_SECS;
            let mut text = format!("@@title {}\n", std::iter::once(crate::iceroot::title(args)).chain(args.iter().cloned()).collect::<Vec<_>>().join("\t"));
            for (i, (step, out)) in steps.iter().take(shown).enumerate() {
                text += &format!("==> {step}\n");
                if i + 1 < shown || !running {
                    text += &format!("{out}\n");
                }
            }
            if !running {
                text += "@@exit 0\n";
            }
            crate::iceroot::parse_job(user, net, &text, running, *started)
        })
        .collect()
}

// ---------- logs ----------

const LINE_MS: i64 = 2000;

/// A line every two seconds, mostly from the relay; the cursor is the last
/// line's time.
pub fn logs(roles: &[&str], cursor: &str, lines: u32) -> (Vec<IceLogLine>, String) {
    let end = now() * 1000 / LINE_MS;
    let from = match cursor.parse::<i64>() {
        Ok(c) => c / LINE_MS + 1,
        Err(_) => end - lines.clamp(1, 2000) as i64 * 2,
    };
    let mut out = vec![];
    for k in from..=end {
        let role = match k % 6 {
            0 => "forger",
            3 if k % 12 == 3 => "forger-first",
            _ => "relay",
        };
        if role == "forger-first" || !roles.contains(&role) {
            continue;
        }
        let h = 1 + (k * LINE_MS / 1000 - 1_796_000_000).max(0) / 8;
        let msg = match (role, k % 4) {
            ("forger", _) => format!("INFO slot {} not ours; next in {} rounds", h, 1 + k % 7),
            (_, 0) => format!("INFO imported block {h} ({} txs)", k % 5),
            (_, 1) => format!("INFO finalized {}", h.saturating_sub(2)),
            (_, 2) => format!("DEBUG peer gossip: {} in, {} out", 9, 8),
            _ => format!("INFO round {} seat {}", 1 + h / 53, k % 53),
        };
        out.push(IceLogLine { t: k * LINE_MS, role: role.into(), msg });
    }
    let skip = out.len().saturating_sub(lines.clamp(1, 2000) as usize);
    let out = out.split_off(skip);
    (out, (end * LINE_MS).to_string())
}

// ---------- root-tbw ----------

const ROOT: u128 = 1_000_000_000_000_000_000;

/// root-tbw beside the node: live, 5% daily, a block about every 53 rounds.
fn tbw(t: i64, height: u64) -> IceTbw {
    let day = 86_400_i64;
    let start = t - t.rem_euclid(day) + 18 * 3600 - if t.rem_euclid(day) < 18 * 3600 { day } else { 0 };
    let ms = |s: i64| s * 1000;
    let amt = |r: f64| ((r * 1e6) as u128 * (ROOT / 1_000_000)).to_string();
    let every = 53 * 8; // seconds between our blocks
    let recent: Vec<IceTbwBlock> = (0..5)
        .map(|i| {
            let at = t - (t % every) - i * every;
            IceTbwBlock { height: height as i64 - (t % every / 8) - i * 53, at: ms(at), round: (height as i64 - i * 53) / 53, reward: amt(2.0), fee: amt(0.0125 + 0.003 * i as f64), payout: amt(2.0125 + 0.003 * i as f64) }
        })
        .collect();
    let in_interval = (t - start) / every;
    let intervals = (0..7)
        .map(|i| {
            let s = start - (i + 1) * day;
            let pool = 2.0125 * (day / every) as f64;
            let owed = pool * 0.05;
            let status = if i == 0 { "paying" } else { "settled" };
            IceTbwInterval {
                start: ms(s),
                end: ms(s + day),
                share_bp: 500,
                days: 1,
                status: status.into(),
                pool: amt(pool),
                owed: amt(owed),
                expected: amt(owed),
                credited: amt(if i == 0 { owed * 0.6 } else { owed }),
                voters: 42 - i % 3,
                rounds: if i == 0 { 1 } else { 1 + (i % 2) },
                note: None,
            }
        })
        .collect();
    let payouts = (0..5)
        .map(|i| IceTbwPayout {
            id: 40 - i,
            at: ms(start - i * day + 20 * 60),
            mode: "live".into(),
            status: if i == 0 { "pending" } else { "done" }.into(),
            intervals: vec![ms(start - (i + 1) * day)],
            total: amt(if i == 0 { 4.1 } else { 10.24 }),
            fees: amt(0.004),
            voters: 41,
        })
        .collect();
    IceTbw {
        user: "node".into(),
        service: "system".into(),
        active: "active".into(),
        since: t - 2 * day - 3000,
        restarts: 0,
        error: String::new(),
        read_at: t - 12,
        status: Some(IceTbwStatus {
            version: "0.1.1".into(),
            validator: IceTbwValidator { name: "frostbyte".into(), address: "tice1qqnxgevx357qskgfqe9w93wpagn5y7um0ftw2u3tzxmxmhvlwl2qccnmc5".into(), network: "testnet".into(), chain_id: 17668 },
            live: true,
            running: true,
            indexed: IceTbwIndexed { height: Some(height), at: Some(ms(t - (t % 8))) },
            terms: Some(IceTbwTerms { share_bp: 500, days: 1, payout: "tice1qqnxgevx357qskgfqe9w93wpagn5y7um0ftw2u3tzxmxmhvlwl2qccnmc5".into(), interval_start: ms(start), interval_end: ms(start + day), window_end: ms(start + 2 * day) }),
            pending_terms: None,
            last_check: Some(IceTbwCheck { at: ms(t - 95), changes: 1 }),
            settling: 1,
            short_or_late: 0,
            in_flight: 1,
            blocks: IceTbwBlocks { count: 1_316, scanned_height: Some(height as i64), in_interval, interval_payout: amt(2.0125 * in_interval as f64), recent },
            intervals,
            paid: IceTbwPaid { count: 38, total: amt(389.12), fees: amt(0.152), failed: 0, pending: 1 },
            payouts,
        }),
    }
}
