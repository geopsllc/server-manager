//! A Heartwood relay and forger on one box, for the preview.

use std::time::{SystemTime, UNIX_EPOCH};

use proto::{IceChain, IceDoctor, IceNode, IceOverview, IceUnit, IceValidator, SoftwareJob};

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn overview(job: Option<SoftwareJob>) -> IceOverview {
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
        tool_version: crate::iceroot::TOOL.lines().find_map(|l| l.strip_prefix("TOOL_VERSION=")).unwrap_or("").into(),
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
            doctor: Some(IceDoctor { at: t - 240, code: 0, summary: "18 ok, 0 warn, 0 fail".into(), lines: vec![] }),
            forger_relays: vec!["127.0.0.1:17668".into()],
        }],
    }
}
