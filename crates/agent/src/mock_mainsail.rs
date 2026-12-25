//! A Mainsail testnet validator with core-control and ark-tbw, for the preview.
//! SM_MOCK_NO_TBW: ark-tbw isn't installed until an install job runs.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use proto::{ArkTbwSettings, ArkTbwStatus, GwBlock, GwHistory, GwRecent, GwService, GwSource, GwStreams, IceVersion, MsCheck, MsGateway, MsGatewayStatus, MsNode, MsOverview, MsProcess, MsTbw, MsUpdates, MsValidator, SoftwareJob};

use crate::mainsail::{State, title};

const STEP_SECS: f32 = 1.2;

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `ark-tbw status --json` as 0.1.5 prints it.
pub const STATUS: &str = r#"{"version":"0.1.5","chain":"mainsail","symbol":"TARK","decimals":18,
 "validator":{"name":"lighthouse","address":"0x9f3C1a7E2b4D6c8A0e1F3b5D7c9E1a3B5d7F9e21","network":"testnet","chain_id":11812},
 "live":false,"running":true,"indexed":{"height":0,"at":0},
 "terms":{"share_bp":5000,"keep_bp":5000,"keep_address":null,"share_fees":false,"every_blocks":10,"at":[],"min_amount":"0"},
 "pending_terms":[],"next_payout":{"own_blocks":4,"blocks_left":6,"at":null},
 "last_payout":{"height":0,"at":0},"last_check":{"at":0,"changes":0},
 "settling":0,"in_flight":0,"voters":3,"blocked":0,
 "unpaid":{"voters":"3999999960000000000","keep":"4000000040000000000"},
 "blocks":{"count":34,"since_height":24820337,"recent":[]},
 "periods":[],
 "paid":{"count":0,"total":"0","fees":"0","failed":0,"pending":0},
 "payouts":[]}"#;

/// Has a job with these arguments run to its end?
fn ran(st: &State, args: &[&str]) -> bool {
    st.mock_ran.lock().unwrap().iter().any(|a| a.iter().map(String::as_str).eq(args.iter().copied())) && !st.mock_jobs.lock().unwrap().values().any(|(t, _, a)| a.iter().map(String::as_str).eq(args.iter().copied()) && t.elapsed().as_secs_f32() < script(a).len() as f32 * STEP_SECS)
}

fn no_tbw() -> bool {
    std::env::var_os("SM_MOCK_NO_TBW").is_some()
}

pub fn tbw_settings() -> ArkTbwSettings {
    ArkTbwSettings {
        api: "https://testnet.mainsailhq.com/api".into(),
        name: "lighthouse".into(),
        enabled: false,
        memo: "lighthouse - true block weight".into(),
        keep_address: String::new(),
        every_blocks: 10,
        min_amount: "0".into(),
        max_fee: "0.1".into(),
        share: "50".into(),
        passphrase: !no_tbw(),
        sweep: false,
        include_self: false,
        can_sweep: true,
    }
}

pub fn overview(st: &State, job: Option<SoftwareJob>) -> MsOverview {
    let t = now();
    // A block every 8 s, so the page looks live.
    let height = 24_800_000 + ((t - 1_796_000_000).max(0) / 8) as u64;
    let last = st.mock_ran.lock().unwrap().iter().rev().find(|a| a.len() == 1 && ["start", "stop", "restart"].contains(&a[0].as_str())).cloned();
    let stopped = last.is_some_and(|a| a[0] == "stop") && ran(st, &["stop"]);
    let core = if ran(st, &["update", "core"]) { "0.0.1-rc.10" } else { "0.0.1-rc.9" };
    let tool = if ran(st, &["update", "self"]) { "5.6 (eb1d304)" } else { "5.5 (3b3d2b1)" };
    let v = |installed: &str, available: &str| IceVersion { installed: installed.into(), available: available.into(), state: if installed == available || available.is_empty() { "current" } else { "update" }.into(), note: String::new() };
    let secret = !ran(st, &["secret-clear"]) || ran(st, &["secret-set"]);
    let upgrading = job.as_ref().is_some_and(|j| j.running);
    let tbw = tbw(st, t, height, upgrading);
    let names = st.mock_names.lock().unwrap().clone();
    let (vname, source) = match &tbw {
        Some(tb) => (tb.config.as_ref().map(|c| c.name.clone()).unwrap_or_default(), "ark-tbw"),
        None => (names.get("alice").cloned().unwrap_or_default(), if names.contains_key("alice") { "page" } else { "" }),
    };
    let mut n = MsNode {
        user: "alice".into(),
        network: "testnet".into(),
        chain_id: 11812,
        tool: true,
        tool_version: tool.split(' ').next().unwrap_or("").into(),
        tool_branch: "ark-ms-test".into(),
        pm2: true,
        checking: false,
        process: Some(MsProcess { status: if stopped { "stopped" } else { "online" }.into(), pid: if stopped { 0 } else { 498_138 }, since: t - 8 * 3600, restarts: 2, memory: 1_957_081_088, cpu: 1.8, version: core.into() }),
        height: (!stopped).then_some(height),
        height_error: if stopped { "the node's JSON-RPC on port 4008 doesn't answer: Connection refused".into() } else { String::new() },
        net_height: Some(height + 1),
        p2p_port: 4000,
        txpool_port: 4007,
        peer_shortage: 0,
        peers_in: 14,
        peers_out: 9,
        secret,
        node_key: if secret { "85eb90f6472a5fa3003c77c2605541376f927e8857418423106bec7c34b687873e043523d690be2ff3a0e3481d50dc19".into() } else { String::new() },
        tbw_mismatch: String::new(),
        consensus: Some(proto::MsConsensus {
            round: 38_946,
            round_block: ((height % 51) + 1) as u32,
            round_size: 51,
            blocks: 100,
            first_try: 87,
            missed: 13,
            block_time_ms: 9_160,
            in_round: secret.then_some(true),
            produced: if secret { 2 } else { 0 },
            error: String::new(),
        }),
        data_size: Some(2_147_483_648),
        disk_free: 61_000_000_000,
        disk_total: 154_000_000_000,
        validator_name: vname.clone(),
        validator_source: if secret { "node".into() } else { source.into() },
        validator: (!vname.is_empty()).then(|| MsValidator {
            name: vname.clone(),
            address: "0x9f3C1a7E2b4D6c8A0e1F3b5D7c9E1a3B5d7F9e21".into(),
            public_key: "85eb90f6472a5fa3003c77c2605541376f927e8857418423106bec7c34b687873e043523d690be2ff3a0e3481d50dc19".into(),
            rank: Some(49),
            resigned: false,
            votes: "3355982247420000000000".into(),
            balance: "5987735150000000000".into(),
            forged: "2606000000000000000000".into(),
            voters: 3,
            produced: 1303,
            last_block: Some(height - 40),
            last_block_at: Some((t - 320) * 1000),
            active: 51,
        }),
        validator_error: String::new(),
        updates: Some(MsUpdates { tool: v(tool, "5.6 (eb1d304)"), core: v(core, "0.0.1-rc.10"), at: t - 600, error: String::new() }),
        checks: vec![],
        updating: vec![],
    };
    n.checks = if stopped {
        vec![MsCheck { level: "fail".into(), text: "Mainsail is stopped in pm2".into() }]
    } else if !secret {
        vec![MsCheck { level: "fail".into(), text: "active validator, but no mnemonic is set: it can't produce blocks".into() }]
    } else {
        vec![MsCheck { level: "ok".into(), text: "Mainsail is online and in sync".into() }]
    };
    MsOverview { accounts: vec!["alice".into(), "bob".into()], nodes: vec![n], jobs: jobs(st), tbw: tbw.into_iter().collect(), gateway: Some(gateway(&st.mock_ran.lock().unwrap(), t, height, job.as_ref().is_some_and(|j| j.running))), job }
}

fn tbw(st: &State, t: i64, height: u64, upgrading: bool) -> Option<MsTbw> {
    if no_tbw() && !ran(st, &["tbw-install", "lighthouse", "https://testnet.mainsailhq.com/api", "50", "-"]) && !st.mock_ran.lock().unwrap().iter().any(|a| a.first().is_some_and(|c| c == "tbw-install")) {
        return None;
    }
    let mut s: ArkTbwStatus = serde_json::from_str(STATUS).unwrap_or_default();
    let cfg = st.mock_tbw.lock().unwrap().clone();
    let ms = t * 1000;
    let upgraded = ran(st, &["tbw", "upgrade"]) && !upgrading;
    let stopped = st.mock_ran.lock().unwrap().iter().rev().find(|a| a.first().is_some_and(|c| c == "tbw") && ["start", "stop", "restart"].contains(&a[1].as_str())).is_some_and(|a| a[1] == "stop");
    s.version = if upgraded { "0.1.6".into() } else { "0.1.5".into() };
    s.live = cfg.enabled;
    s.running = !stopped;
    s.indexed = proto::IceTbwIndexed { height: Some(height - 3), at: Some(ms - 25_000) };
    if let Some(tm) = s.terms.as_mut() {
        tm.share_bp = (cfg.share.parse::<f64>().unwrap_or(50.0) * 100.0).round() as u32;
        tm.keep_bp = 10_000 - tm.share_bp;
        tm.every_blocks = Some(cfg.every_blocks);
        tm.keep_address = (!cfg.keep_address.is_empty()).then(|| cfg.keep_address.clone());
        tm.sweep = Some(cfg.sweep && !cfg.keep_address.is_empty());
        (tm.sweep_now, tm.sweep_now_at) = if tm.sweep == Some(true) { (Some("873100000000000000".into()), Some(ms - 240_000)) } else { (None, None) };
    }
    s.last_check = Some(proto::IceTbwCheck { at: ms - 1_200_000, changes: 0 });
    s.last_payout = Some(proto::ArkTbwLast { height: height as i64 - 420, at: ms - 3_900_000 });
    let bh = |k: i64| height as i64 - 40 - k * 107;
    s.blocks.recent = (0..5)
        .map(|k| proto::ArkTbwBlock { height: bh(k), at: ms - 320_000 - k * 856_000, reward: "2000000000000000000".into(), fee: if k == 2 { "31500000000000000".into() } else { "0".into() }, share_bp: 5000, voters: 3, payout: "999999990000000000".into(), kept: "1000000010000000000".into() })
        .collect();
    s.periods = vec![
        proto::ArkTbwPeriod { status: "open".into(), from_height: height as i64 - 419, to_height: None, start: Some(ms - 3_400_000), end: None, mode: None, payout_id: None, blocks: 4, expected: "3999999960000000000".into(), own: Some("960000000000000000".into()), paid: "0".into(), voters: 0 },
        proto::ArkTbwPeriod { status: "done".into(), from_height: height as i64 - 4700, to_height: Some(height as i64 - 420), start: Some(ms - 42_000_000), end: Some(ms - 3_900_000), mode: Some("shadow".into()), payout_id: Some(3), blocks: 10, expected: "9999999900000000000".into(), own: Some("2400000000000000000".into()), paid: "9999999900000000000".into(), voters: 2 },
        proto::ArkTbwPeriod { status: "done".into(), from_height: height as i64 - 9100, to_height: Some(height as i64 - 4701), start: Some(ms - 80_000_000), end: Some(ms - 42_500_000), mode: Some("shadow".into()), payout_id: Some(2), blocks: 10, expected: "9999999900000000000".into(), own: Some("2400000000000000000".into()), paid: "9999999900000000000".into(), voters: 2 },
        proto::ArkTbwPeriod { status: "done".into(), from_height: height as i64 - 13400, to_height: Some(height as i64 - 9101), start: Some(ms - 118_000_000), end: Some(ms - 80_500_000), mode: Some("shadow".into()), payout_id: Some(1), blocks: 10, expected: "9999999900000000000".into(), own: Some("2400000000000000000".into()), paid: "9999999900000000000".into(), voters: 2 },
    ];
    s.payouts = (1..=3)
        .rev()
        .map(|id| proto::ArkTbwPayout { id, at: ms - 3_900_000 - (3 - id) * 38_000_000, height: height as i64 - 420 - (3 - id) * 4300, mode: if cfg.enabled && id == 3 { "live".into() } else { "shadow".into() }, status: "done".into(), reason: "block count".into(), voters: 2, total: "19999531630000000000".into(), to_voters: "9999999900000000000".into(), own: Some("2400000000000000000".into()), fees: "0".into(), sweep: Some(if cfg.enabled && cfg.sweep && id == 3 { "1250000000000000000".into() } else { "0".into() }) })
        .collect();
    Some(MsTbw {
        updating: false,
        user: "alice".into(),
        service: "system".into(),
        active: if stopped { "inactive".into() } else { "active".into() },
        since: t - 7 * 3600,
        restarts: 0,
        error: String::new(),
        read_at: t - 5,
        status: Some(s),
        version: if upgraded { "0.1.6".into() } else { "0.1.5".into() },
        latest: "0.1.6".into(),
        latest_tag: "mainsail-v0.1.6".into(),
        update: !upgraded,
        update_at: t - 900,
        update_error: String::new(),
        config: Some(cfg),
    })
}

/// `ran`: the jobs started so far.
pub fn gateway(ran: &[Vec<String>], t: i64, height: u64, busy: bool) -> MsGateway {
    let did = |a: &str| ran.iter().any(|x| x.len() == 2 && x[0] == "gateway" && x[1] == a);
    let last = ran.iter().rev().find(|a| a[0] == "gateway").map(|a| a[1].clone());
    let up = last.as_deref() != Some("stop") || busy;
    let version = if did("update") && !busy { "0.1.3" } else { "0.1.2" };
    let ms = t * 1000 - (t % 8) * 1000;
    let names = [Some("lighthouse"), Some("harbor"), None, Some("beacon_7"), Some("northwind")];
    let status = MsGatewayStatus {
        ok: up,
        problems: if up { vec![] } else { vec!["the service is inactive".into(), "the gateway does not answer on 127.0.0.1:8470".into()] },
        version: up.then(|| version.into()),
        installed: version.into(),
        listen: "127.0.0.1:8470".into(),
        service: GwService { state: if up { "active" } else { "inactive" }.into(), started: up.then_some((t - 5 * 3600) * 1000), restarts: Some(0), memory_bytes: up.then_some(14_209_024) },
        block: if up { GwBlock { number: Some(height), age_s: Some(t % 8), lag_ms: Some(473), round: Some(1960) } } else { GwBlock::default() },
        source: if up { GwSource { last: Some("webhook".into()), pushed: Some(2_241), polled: Some(3) } } else { GwSource::default() },
        history: GwHistory { keep_days: Some(30), from: up.then_some(height - 102_000), since: up.then_some((t - 9 * 86_400 - 9_000) * 1000), db_bytes: up.then_some(89_358_336) },
        streams: if up { GwStreams { open: Some(2), peak: Some(20), max: Some(250) } } else { GwStreams::default() },
        recent: if up { names.iter().enumerate().map(|(i, n)| GwRecent { number: Some(height - i as u64), at: Some(ms - i as i64 * 8000), proposer: Some("0x9f3C1a7E2b4D6c8A0e1F3b5D7c9E1a3B5d7F9e21".into()), username: n.map(String::from), transactions: Some(if i == 3 { 2 } else { 0 }) }).collect() } else { vec![] },
    };
    MsGateway { status: Some(status), latest: "0.1.3".into(), update: version != "0.1.3", update_at: t - 700, ..Default::default() }
}

fn script(args: &[String]) -> Vec<(&'static str, &'static str)> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["update", "core"] => vec![("ccontrol update core", "✔ Updating Mainsail (1m 12s)\n✔ Restarting Mainsail (0m 4s)\nAll Done!")],
        ["update", "self"] => vec![("ccontrol update self", "Updating 3b3d2b1..eb1d304\nFast-forward\n ccontrol.sh | 41 ++++++++++++----\nAll Done!")],
        ["update", _] => vec![("ccontrol update check", "core-control v5.5 hash: 3b3d2b1 status: stale\nmainsail v0.0.1-rc.9 remote (rc): v0.0.1-rc.10 status: stale")],
        ["restart", "safe"] => vec![("ccontrol restart safe", "✔ Safe moment found (0m 41s)\n✔ Restarting Mainsail (0m 4s)\nAll Done!")],
        ["logs"] => vec![("The last 200 lines of pm2's mainsail log", "[2026-12-10 21:40:02.114] INFO : Block 24,823,371 committed (round 0)\n[2026-12-10 21:40:10.208] INFO : Block 24,823,372 committed (round 0)")],
        ["secret-set"] => vec![("ccontrol secret set - (the mnemonic comes on stdin)", "All Done! Mainsail restarted with the new secret.")],
        ["secret-clear"] => vec![("ccontrol secret clear", "All Done!")],
        ["tbw-install", ..] => vec![
            ("Installing ark-tbw from https://raw.githubusercontent.com/geopsllc/ark-tbw/mainsail/install.sh", "    rootless (a user service, ~/.local/bin), in shadow mode: nothing is sent until payouts are enabled"),
            ("downloading ark-tbw mainsail-v0.1.6 (x86_64)", "==> checksum OK"),
            ("wrote /home/alice/.ark-tbw/config.toml (payouts in SHADOW mode: nothing is sent until you set payout.enabled = true)", ""),
            ("installing the user service", "Created symlink '/home/alice/.config/systemd/user/default.target.wants/ark-tbw.service'."),
        ],
        ["tbw-share", _] => vec![("ark-tbw share set", "voter share from block 24,823,500 on")],
        ["tbw", "check"] => vec![("ark-tbw check", "api         OK, testnet, chain 11812, block 24,823,371\nvalidator   lighthouse, active, rank 49\npayouts     SHADOW mode: payouts are computed and recorded, nothing is sent")],
        ["tbw", "upgrade"] => vec![("ark-tbw upgrade", "installed  0.1.5\nlatest     0.1.6 (mainsail-v0.1.6)\n==> checksum OK\n==> service restarted")],
        ["tbw", "logs"] => vec![("journalctl -u ark-tbw -n 200", "2026-12-10T21:40:02+00:00 ark-tbw[2211]: block 24,823,331 split: 3 voters\n2026-12-10T21:40:32+00:00 ark-tbw[2211]: synced to block 24,823,368")],
        ["tbw", "pay-now"] => vec![("ark-tbw pay-now", "asked the service to pay out now")],
        ["tbw", x] if ["start", "stop", "restart", "reload"].contains(x) => vec![("systemctl ark-tbw", "done")],
        ["tbw", _] => vec![("ark-tbw", "done")],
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
            crate::iceroot::parse_job(user, "mainsail", &text, running, *started)
        })
        .collect()
}

// ---------- logs ----------

const LINE_MS: i64 = 1500;

/// A line every 1.5 s: Mainsail mostly, ark-tbw now and then; the cursor is the last time.
pub fn logs(sources: &[&str], cursor: &str, lines: u32) -> (Vec<proto::IceLogLine>, String) {
    let end = now() * 1000 / LINE_MS;
    let from = cursor.parse::<i64>().map(|c| c / LINE_MS + 1).unwrap_or(end - lines.clamp(1, 2000) as i64);
    let mut out = vec![];
    for k in from..=end {
        let h = 24_800_000 + (k * LINE_MS / 1000 - 1_796_000_000).max(0) / 8;
        let (src, msg) = match k % 9 {
            3 => ("ark-gateway", format!("block {h} pushed, 0 transactions")),
            0 => ("ark-tbw", format!("block {h} split: 3 voters")),
            4 if k % 36 == 4 => ("errors", "WARN: peer 203.0.113.7 timed out".to_string()),
            1 | 5 => ("mainsail", format!("INFO: Received block {h} from 198.51.100.{}", 10 + k % 40)),
            _ => ("mainsail", format!("INFO:   [P2P] 198.51.100.{} has downloaded 1 block from block number {h}", 10 + k % 40)),
        };
        if sources.contains(&src) {
            out.push(proto::IceLogLine { t: k * LINE_MS, role: src.into(), msg });
        }
    }
    (out, (end * LINE_MS).to_string())
}
