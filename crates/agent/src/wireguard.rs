//! WireGuard: tunnels in /etc/wireguard, their peers and live state, adding and removing
//! clients, and new tunnels.
//!
//! The server's config files are edited in place: only the lines for the peer being added
//! or removed (and ListenPort) change, so comments and hand-written PostUp rules survive.
//! Changes reach a running tunnel through `wg syncconf` (connected clients stay up) plus
//! the routes wg-quick would have added for new peers.
//!
//! Server Manager's own data lives in /etc/wireguard/server-manager/ (root-only):
//! `IFACE.json` (endpoint, DNS, pools, client names) and `IFACE/KEY.conf`, each client's
//! config with its private key, so it can be shown again as text or QR code.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use proto::{WgClientConfig, WgNewTunnel, WgOverview, WgPeer, WgTunnel, WgTunnelSettings};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::software;

pub struct State {
    /// /etc/wireguard, or a sandbox in mock mode.
    dir: PathBuf,
    mock: Option<Mutex<MockState>>,
    /// One change at a time: config edits are read-modify-write.
    lock: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct MockState {
    /// Tunnels that are up / start at boot.
    up: Vec<String>,
    enabled: Vec<String>,
}

impl State {
    pub fn new(mock: bool) -> Self {
        if !mock {
            return State { dir: "/etc/wireguard".into(), mock: None, lock: Default::default() };
        }
        let dir = std::env::temp_dir().join("server-manager-mock-wireguard");
        if !dir.join("wg0.conf").exists() {
            let _ = mock_seed(&dir);
        }
        State { dir, mock: Some(Mutex::new(MockState { up: vec!["wg0".into()], enabled: vec!["wg0".into()] })), lock: Default::default() }
    }

    fn conf(&self, iface: &str) -> PathBuf {
        self.dir.join(format!("{iface}.conf"))
    }
    fn store(&self) -> PathBuf {
        self.dir.join("server-manager")
    }
    fn meta_path(&self, iface: &str) -> PathBuf {
        self.store().join(format!("{iface}.json"))
    }
    fn client_path(&self, iface: &str, key: &str) -> PathBuf {
        self.store().join(iface).join(format!("{}.conf", key.replace('/', "_").replace('+', "-").trim_end_matches('=')))
    }
}

/// What Server Manager remembers about a tunnel beyond its config file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Meta {
    #[serde(default)]
    endpoint: String,
    #[serde(default)]
    dns: Vec<String>,
    #[serde(default)]
    lan: Vec<String>,
    #[serde(default)]
    pool_v4: String,
    #[serde(default)]
    pool_v6: String,
    /// Client names by public key.
    #[serde(default)]
    names: BTreeMap<String, String>,
    /// Clients whose config changed (new keys, IPv6) and hasn't been shown since.
    #[serde(default)]
    changed: BTreeSet<String>,
}

// ---------- config files ----------

/// A wg-quick config kept as its lines, so edits leave everything else alone.
#[derive(Debug, Clone)]
struct Conf {
    lines: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct PeerBlock {
    public_key: String,
    allowed_ips: Vec<String>,
    keepalive: Option<u16>,
    name: Option<String>,
    /// Line range [start, end) to remove, including its name comment.
    start: usize,
    end: usize,
}

fn kv(line: &str) -> Option<(String, String)> {
    let l = line.trim();
    if l.starts_with('#') || l.starts_with(';') {
        return None;
    }
    let (k, v) = l.split_once('=')?;
    Some((k.trim().to_ascii_lowercase(), v.trim().to_string()))
}

fn is_comment(l: &str) -> bool {
    let t = l.trim_start();
    t.starts_with('#') || t.starts_with(';')
}

/// "### Client phone", "# Name = phone", "### begin phone ###", "# phone" → "phone".
fn comment_name(l: &str) -> Option<String> {
    let mut t = l.trim().trim_start_matches(['#', ';']).trim().trim_end_matches('#').trim();
    for p in ["Client:", "Client", "client", "Name:", "Name =", "Name=", "name:", "Peer:", "Peer", "begin", "BEGIN"] {
        if let Some(r) = t.strip_prefix(p) {
            if r.is_empty() || r.starts_with([' ', ':', '=']) {
                t = r.trim_start_matches([' ', ':', '=']).trim();
                break;
            }
        }
    }
    (!t.is_empty() && t.len() <= 60 && !t.contains('=')).then(|| t.to_string())
}

impl Conf {
    fn parse(text: &str) -> Conf {
        Conf { lines: text.lines().map(str::to_string).collect() }
    }

    fn render(&self) -> String {
        let mut s = self.lines.join("\n");
        s.push('\n');
        s
    }

    /// (header index, section name lowercased) for each [Section].
    fn headers(&self) -> Vec<(usize, String)> {
        self.lines.iter().enumerate().filter_map(|(i, l)| l.trim().strip_prefix('[').and_then(|r| r.strip_suffix(']')).map(|n| (i, n.trim().to_ascii_lowercase()))).collect()
    }

    fn section_end(&self, header: usize) -> usize {
        self.headers().into_iter().map(|(i, _)| i).find(|&i| i > header).unwrap_or(self.lines.len())
    }

    /// Values of `key` in the [Interface] section (keys may repeat, values may be lists).
    fn interface_values(&self, key: &str) -> Vec<String> {
        let Some((h, _)) = self.headers().into_iter().find(|(_, n)| n == "interface") else { return vec![] };
        let end = self.section_end(h);
        self.lines[h + 1..end].iter().filter_map(|l| kv(l)).filter(|(k, _)| k == key).map(|(_, v)| v).collect()
    }

    fn interface_list(&self, key: &str) -> Vec<String> {
        self.interface_values(key).iter().flat_map(|v| v.split(',')).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
    }

    fn peers(&self) -> Vec<PeerBlock> {
        let headers = self.headers();
        let mut out = vec![];
        for (n, (h, name)) in headers.iter().enumerate() {
            if name != "peer" {
                continue;
            }
            let next = headers.get(n + 1).map(|x| x.0).unwrap_or(self.lines.len());
            // The comment block right above the header names the peer and goes with it.
            let mut start = *h;
            while start > 0 && is_comment(&self.lines[start - 1]) {
                start -= 1;
            }
            // Comments right before the next header belong to the next peer.
            let mut end = next;
            if next < self.lines.len() {
                while end > h + 1 && is_comment(&self.lines[end - 1]) {
                    end -= 1;
                }
            }
            let mut p = PeerBlock { start, end, ..Default::default() };
            p.name = (start..*h).rev().find_map(|i| comment_name(&self.lines[i])).or_else(|| (h + 1..end).find(|&i| is_comment(&self.lines[i])).and_then(|i| comment_name(&self.lines[i])));
            for l in &self.lines[h + 1..end] {
                match kv(l) {
                    Some((k, v)) if k == "publickey" => p.public_key = v,
                    Some((k, v)) if k == "allowedips" => p.allowed_ips.extend(v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty())),
                    Some((k, v)) if k == "persistentkeepalive" => p.keepalive = v.parse().ok(),
                    _ => {}
                }
            }
            out.push(p);
        }
        out
    }

    fn add_peer(&mut self, name: &str, public_key: &str, psk: &str, allowed: &[String]) {
        while self.lines.last().is_some_and(|l| l.trim().is_empty()) {
            self.lines.pop();
        }
        self.lines.push(String::new());
        self.lines.push(format!("### Client {name}"));
        self.lines.push("[Peer]".into());
        self.lines.push(format!("PublicKey = {public_key}"));
        self.lines.push(format!("PresharedKey = {psk}"));
        self.lines.push(format!("AllowedIPs = {}", allowed.join(", ")));
    }

    fn remove_peer(&mut self, public_key: &str) -> Option<PeerBlock> {
        let p = self.peers().into_iter().find(|p| p.public_key == public_key)?;
        let mut end = p.end;
        // Take one blank line along so removals don't pile up empty lines.
        if end < self.lines.len() && self.lines[end].trim().is_empty() {
            end += 1;
        } else if p.start > 0 && self.lines[p.start - 1].trim().is_empty() && end >= self.lines.len() {
            self.lines.drain(p.start - 1..end);
            return Some(p);
        }
        self.lines.drain(p.start..end);
        Some(p)
    }

    /// Set (or add) a key in [Interface].
    fn set_interface(&mut self, key: &str, value: &str) {
        self.set_section("interface", key, value);
    }

    /// Set a key in the first section called `section`: the first line with that key
    /// gets the value, any further ones go (keys like Address may repeat), and a missing
    /// key is added after the section's last setting.
    fn set_section(&mut self, section: &str, key: &str, value: &str) -> bool {
        let Some((h, _)) = self.headers().into_iter().find(|(_, n)| n == section) else { return false };
        let end = self.section_end(h);
        self.set_in(h, end, key, value);
        true
    }

    fn set_in(&mut self, header: usize, end: usize, key: &str, value: &str) {
        let lk = key.to_ascii_lowercase();
        let hits: Vec<usize> = (header + 1..end).filter(|&i| kv(&self.lines[i]).is_some_and(|(k, _)| k == lk)).collect();
        match hits.first() {
            Some(&first) => {
                self.lines[first] = format!("{key} = {value}");
                for &i in hits[1..].iter().rev() {
                    self.lines.remove(i);
                }
            }
            None => {
                let at = (header + 1..end).rev().find(|&i| kv(&self.lines[i]).is_some()).map(|i| i + 1).unwrap_or(header + 1);
                self.lines.insert(at, format!("{key} = {value}"));
            }
        }
    }

    /// Values of `key` in the first `section` (lists split on commas).
    fn section_list(&self, section: &str, key: &str) -> Vec<String> {
        let Some((h, _)) = self.headers().into_iter().find(|(_, n)| n == section) else { return vec![] };
        let end = self.section_end(h);
        self.lines[h + 1..end].iter().filter_map(|l| kv(l)).filter(|(k, _)| k == key).flat_map(|(_, v)| v.split(',').map(|s| s.trim().to_string()).collect::<Vec<_>>()).filter(|s| !s.is_empty()).collect()
    }

    /// Set a key in the [Peer] block with this public key.
    fn set_peer(&mut self, public_key: &str, key: &str, value: &str) -> bool {
        let Some(p) = self.peers().into_iter().find(|p| p.public_key == public_key) else { return false };
        let Some(h) = (p.start..p.end).find(|&i| self.lines[i].trim().eq_ignore_ascii_case("[peer]")) else { return false };
        self.set_in(h, p.end, key, value);
        true
    }
}

/// Whether the tunnel itself has IPv6: an IPv6 address of its own or a peer with one.
fn has_v6(conf: &Conf) -> bool {
    conf.interface_list("address").iter().chain(conf.peers().iter().flat_map(|p| p.allowed_ips.iter())).filter_map(|a| parse_net(a)).any(|(a, len)| a.is_ipv6() && len > 0)
}

/// A client config with new keys put in, everything else as it was.
fn rekey_client(text: &str, private: Option<&str>, psk: Option<&str>, server_key: Option<&str>) -> String {
    let mut c = Conf::parse(text);
    if let Some(k) = private {
        c.set_section("interface", "PrivateKey", k);
    }
    if let Some(k) = server_key {
        c.set_section("peer", "PublicKey", k);
    }
    if let Some(k) = psk {
        c.set_section("peer", "PresharedKey", k);
    }
    c.render()
}

/// A client config given IPv6: `v6` joins its addresses, and what it sends through the
/// tunnel gains ::/0 (full tunnel) or the IPv6 pool (split). None if it already has IPv6.
fn client_with_v6(text: &str, v6: IpAddr, pool6: &str) -> Option<String> {
    let mut c = Conf::parse(text);
    let mut addrs = c.section_list("interface", "address");
    if addrs.iter().any(|a| a.contains(':')) || addrs.is_empty() {
        return None;
    }
    addrs.push(format!("{v6}/128"));
    c.set_section("interface", "Address", &addrs.join(", "));
    let mut allowed = c.section_list("peer", "allowedips");
    if !allowed.iter().any(|a| a.contains(':')) {
        allowed.push(if allowed.iter().any(|a| a == "0.0.0.0/0") { "::/0".to_string() } else { pool6.to_string() });
        c.set_section("peer", "AllowedIPs", &allowed.join(", "));
    }
    Some(c.render())
}

// ---------- addresses ----------

fn parse_net(s: &str) -> Option<(IpAddr, u8)> {
    let (a, len) = match s.trim().split_once('/') {
        Some((a, l)) => (a.parse::<IpAddr>().ok()?, l.parse::<u8>().ok()?),
        None => {
            let a = s.trim().parse::<IpAddr>().ok()?;
            (a, if a.is_ipv4() { 32 } else { 128 })
        }
    };
    ((a.is_ipv4() && len <= 32) || (a.is_ipv6() && len <= 128)).then_some((a, len))
}

fn network((a, len): (IpAddr, u8)) -> (IpAddr, u8) {
    match a {
        IpAddr::V4(v) => (IpAddr::V4((u32::from(v) & if len == 0 { 0 } else { u32::MAX << (32 - len) }).into()), len),
        IpAddr::V6(v) => (IpAddr::V6((u128::from(v) & if len == 0 { 0 } else { u128::MAX << (128 - len) }).into()), len),
    }
}

fn contains(net: (IpAddr, u8), a: IpAddr) -> bool {
    a.is_ipv4() == net.0.is_ipv4() && network((a, net.1)).0 == network(net).0
}

/// The pools clients get addresses from: set in Meta, else the tunnel's own address
/// networks, else guessed from the peers (/24 around IPv4 hosts, /64 around IPv6 ones).
fn pools(conf: &Conf, meta: &Meta) -> (Option<(IpAddr, u8)>, Option<(IpAddr, u8)>) {
    let own: Vec<(IpAddr, u8)> = conf.interface_list("address").iter().filter_map(|a| parse_net(a)).map(network).collect();
    let hosts: Vec<IpAddr> = conf.peers().iter().flat_map(|p| p.allowed_ips.clone()).filter_map(|a| parse_net(&a)).filter(|(a, l)| (a.is_ipv4() && *l == 32) || (a.is_ipv6() && *l == 128)).map(|(a, _)| a).collect();
    let pick = |set: &str, v4: bool| -> Option<(IpAddr, u8)> {
        if let Some(n) = parse_net(set).filter(|n| n.0.is_ipv4() == v4) {
            return Some(network(n));
        }
        if let Some(n) = own.iter().find(|n| n.0.is_ipv4() == v4 && n.1 < if v4 { 32 } else { 128 }) {
            return Some(*n);
        }
        // Skip default routes and the like: only private/ULA/global unicast hosts count.
        let h = hosts.iter().find(|a| a.is_ipv4() == v4)?;
        Some(network((*h, if v4 { 24 } else { 64 })))
    };
    (pick(&meta.pool_v4, true), pick(&meta.pool_v6, false))
}

/// The IPv6 address for host number `n`: the same digits as the IPv4 host part
/// (…::20 for .20), which is how hand-built tunnels usually number them.
fn v6_for(pool: (IpAddr, u8), n: u32) -> Option<IpAddr> {
    let IpAddr::V6(base) = pool.0 else { return None };
    let id = u128::from_str_radix(&n.to_string(), 16).ok()?;
    let host_bits = 128 - pool.1 as u32;
    if host_bits < 128 && id >> host_bits != 0 {
        return None;
    }
    Some(IpAddr::V6(Ipv6Addr::from(u128::from(base) | id)))
}

/// Next free addresses: one past the highest IPv4 host in use (so numbering carries on),
/// else the first gap from .2.
fn next_addresses(conf: &Conf, meta: &Meta) -> Result<Vec<String>> {
    let (p4, p6) = pools(conf, meta);
    if p4.is_none() && p6.is_none() {
        bail!("this tunnel has no address pool: set one in its settings");
    }
    let used: Vec<IpAddr> = conf.interface_list("address").iter().chain(conf.peers().iter().flat_map(|p| p.allowed_ips.iter())).filter_map(|a| parse_net(a)).map(|(a, _)| a).collect();
    let taken = |n: u32| -> bool {
        let v4 = p4.and_then(|p| v4_for(p, n));
        let v6 = p6.and_then(|p| v6_for(p, n));
        v4.is_some_and(|a| used.contains(&a)) || v6.is_some_and(|a| used.contains(&a))
    };
    let max_n = match p4 {
        Some((_, len)) => (1u32 << (32 - len as u32)).saturating_sub(2),
        None => 9999,
    };
    let highest = used.iter().filter_map(|a| p4.filter(|p| contains(*p, *a)).map(|p| u32::from(match a { IpAddr::V4(v) => *v, _ => Ipv4Addr::UNSPECIFIED }) - u32::from(match p.0 { IpAddr::V4(v) => v, _ => Ipv4Addr::UNSPECIFIED }))).max();
    let highest = highest.or_else(|| {
        // IPv6-only: read the host digits back as a decimal number.
        used.iter().filter(|a| p6.is_some_and(|p| contains(p, **a))).filter_map(|a| match a { IpAddr::V6(v) => format!("{:x}", u128::from(*v) & 0xffff).parse::<u32>().ok(), _ => None }).max()
    });
    let candidates = highest.map(|h| h + 1..=max_n).into_iter().flatten().chain(2..=max_n);
    for n in candidates {
        if taken(n) {
            continue;
        }
        let mut out = vec![];
        if let Some(p) = p4 {
            out.push(format!("{}/32", v4_for(p, n).context("the IPv4 pool is full")?));
        }
        if let Some(p) = p6 {
            out.push(format!("{}/128", v6_for(p, n).context("no IPv6 address left in the pool")?));
        }
        return Ok(out);
    }
    bail!("no free addresses left in this tunnel's pool")
}

fn v4_for(pool: (IpAddr, u8), n: u32) -> Option<IpAddr> {
    let IpAddr::V4(base) = pool.0 else { return None };
    let size = 1u64 << (32 - pool.1 as u32);
    ((n as u64) < size.saturating_sub(1) && n > 0).then(|| IpAddr::V4(Ipv4Addr::from(u32::from(base) + n)))
}

// ---------- keys ----------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(bytes: &[u8]) -> String {
    let mut s = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

async fn wg(st: &State, args: &[&str], input: Option<&str>) -> Result<String> {
    if st.mock.is_some() {
        bail!("not in mock mode");
    }
    let mut cmd = Command::new("/usr/bin/wg");
    cmd.args(args).stdin(if input.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() }).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().context("running wg")?;
    if let Some(i) = input {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(i.as_bytes()).await?;
        drop(stdin);
    }
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        bail!("wg {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn genkey(st: &State) -> Result<String> {
    if st.mock.is_some() {
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).ok();
        return Ok(base64(&b));
    }
    wg(st, &["genkey"], None).await
}

async fn pubkey(st: &State, private: &str) -> Result<String> {
    if !proto::validate::wg_key(private) {
        bail!("not a WireGuard key");
    }
    if st.mock.is_some() {
        // Not real Curve25519: a stable stand-in so mock keys pair up.
        let mut b = [0u8; 32];
        for (i, chunk) in b.chunks_mut(4).enumerate() {
            chunk.copy_from_slice(&crc32fast::hash(format!("{i}{private}").as_bytes()).to_le_bytes());
        }
        return Ok(base64(&b));
    }
    wg(st, &["pubkey"], Some(private)).await
}

async fn genpsk(st: &State) -> Result<String> {
    if st.mock.is_some() {
        return genkey(st).await;
    }
    wg(st, &["genpsk"], None).await
}

// ---------- files ----------

fn write_private(path: &Path, text: &str) -> Result<()> {
    let dir = path.parent().context("bad path")?;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let tmp = path.with_extension("smtmp");
    std::fs::write(&tmp, text)?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn read_meta(st: &State, iface: &str) -> Meta {
    std::fs::read_to_string(st.meta_path(iface)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write_meta(st: &State, iface: &str, m: &Meta) -> Result<()> {
    write_private(&st.meta_path(iface), &serde_json::to_string_pretty(m)?)
}

fn read_conf(st: &State, iface: &str) -> Result<Conf> {
    if !proto::validate::wg_iface(iface) {
        bail!("invalid tunnel name");
    }
    let text = std::fs::read_to_string(st.conf(iface)).with_context(|| format!("no tunnel {iface}"))?;
    Ok(Conf::parse(&text))
}

fn tunnel_names(st: &State) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(&st.dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".conf")).map(str::to_string))
        .filter(|n| proto::validate::wg_iface(n))
        .collect();
    names.sort();
    names
}

// ---------- live state ----------

#[derive(Default)]
struct Live {
    public_key: String,
    listen_port: Option<u16>,
    /// By public key: endpoint, handshake, rx, tx.
    peers: BTreeMap<String, (Option<String>, i64, u64, u64)>,
}

async fn live(st: &State, iface: &str, conf: &Conf) -> Option<Live> {
    if let Some(m) = &st.mock {
        if !m.lock().unwrap().up.iter().any(|u| u == iface) {
            return None;
        }
        let now = crate::security::now();
        let mut l = Live { listen_port: conf.interface_values("listenport").first().and_then(|p| p.parse().ok()), ..Default::default() };
        l.public_key = pubkey(st, conf.interface_values("privatekey").first().map(String::as_str).unwrap_or("")).await.unwrap_or_default();
        for (i, p) in conf.peers().iter().enumerate() {
            let seen = i % 3 != 2;
            l.peers.insert(p.public_key.clone(), (seen.then(|| format!("198.51.100.{}:{}", 20 + i, 40000 + i * 7)), if seen { now - 40 - i as i64 * 900 } else { 0 }, if seen { 12_000_000 * (i as u64 + 1) } else { 0 }, if seen { 90_000_000 * (i as u64 + 1) } else { 0 }));
        }
        return Some(l);
    }
    let dump = wg(st, &["show", iface, "dump"], None).await.ok()?;
    let mut lines = dump.lines();
    let first: Vec<&str> = lines.next()?.split('\t').collect();
    let mut l = Live { public_key: first.get(1).unwrap_or(&"").to_string(), listen_port: first.get(2).and_then(|p| p.parse().ok()), ..Default::default() };
    for line in lines {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 8 {
            continue;
        }
        let endpoint = (f[2] != "(none)").then(|| f[2].to_string());
        l.peers.insert(f[0].to_string(), (endpoint, f[4].parse().unwrap_or(0), f[5].parse().unwrap_or(0), f[6].parse().unwrap_or(0)));
    }
    Some(l)
}

async fn systemctl_query(st: &State, what: &str, iface: &str) -> bool {
    if let Some(m) = &st.mock {
        let m = m.lock().unwrap();
        return if what == "is-enabled" { m.enabled.iter().any(|x| x == iface) } else { m.up.iter().any(|x| x == iface) };
    }
    Command::new("/usr/bin/systemctl").args([what, "--quiet", &format!("wg-quick@{iface}")]).status().await.map(|s| s.success()).unwrap_or(false)
}

fn sysctl(key: &str) -> bool {
    std::fs::read_to_string(format!("/proc/sys/{}", key.replace('.', "/"))).map(|s| s.trim() == "1").unwrap_or(false)
}

/// Whether masquerading is set up: in the tunnel's PostUp, else anywhere in nftables
/// (iptables-nft rules show up there too). Returns (IPv4, IPv6).
async fn nat(st: &State, conf: &Conf) -> (bool, bool) {
    let post: Vec<String> = conf.interface_values("postup");
    let mut v4 = post.iter().any(|p| p.split(';').any(|c| c.contains("iptables ") && !c.contains("ip6tables") && c.contains("MASQUERADE")));
    let mut v6 = post.iter().any(|p| p.split(';').any(|c| c.contains("ip6tables") && c.contains("MASQUERADE")));
    if st.mock.is_some() {
        return (true, false);
    }
    if !(v4 && v6) {
        if let Ok(o) = Command::new("nft").args(["list", "ruleset"]).output().await {
            let mut family = "";
            for l in String::from_utf8_lossy(&o.stdout).lines() {
                let t = l.trim();
                if let Some(r) = t.strip_prefix("table ") {
                    family = r.split_whitespace().next().unwrap_or("");
                    family = match family {
                        "ip" => "ip",
                        "ip6" => "ip6",
                        "inet" => "inet",
                        _ => "",
                    };
                } else if t.contains("masquerade") {
                    v4 |= family == "ip" || family == "inet";
                    v6 |= family == "ip6";
                }
            }
        }
    }
    (v4, v6)
}

async fn ufw_blocks(st: &State, port: u16) -> bool {
    if st.mock.is_some() || !Path::new("/usr/sbin/ufw").exists() {
        return false;
    }
    let Ok(o) = Command::new("/usr/sbin/ufw").arg("status").output().await else { return false };
    let s = String::from_utf8_lossy(&o.stdout);
    s.contains("Status: active") && !s.lines().any(|l| l.split_whitespace().next().is_some_and(|f| f == port.to_string() || f == format!("{port}/udp")))
}

/// The interface the default route leaves through, and its on-link private networks
/// (what a split tunnel should reach besides the tunnel).
async fn uplink(st: &State) -> (String, Vec<String>) {
    if st.mock.is_some() {
        return ("enp1s0".into(), vec!["192.168.1.0/24".into()]);
    }
    let json = |args: &'static [&'static str]| async move {
        let o = Command::new("ip").args(args).output().await.ok()?;
        serde_json::from_slice::<serde_json::Value>(&o.stdout).ok()
    };
    let mut dev = String::new();
    let mut lan = vec![];
    for (args, def) in [(&["-j", "-4", "route", "show"][..], "default"), (&["-j", "-6", "route", "show"][..], "default")] {
        let Some(v) = json(args).await else { continue };
        let routes = v.as_array().cloned().unwrap_or_default();
        if dev.is_empty() {
            dev = routes.iter().find(|r| r["dst"] == def).and_then(|r| r["dev"].as_str()).unwrap_or("").to_string();
        }
        for r in routes.iter().filter(|r| r.get("gateway").is_none() && r["dev"].as_str() == Some(dev.as_str())) {
            let Some(n) = r["dst"].as_str().and_then(parse_net) else { continue };
            let private = match n.0 {
                IpAddr::V4(v) => v.is_private(),
                IpAddr::V6(v) => (v.segments()[0] & 0xfe00) == 0xfc00,
            };
            if private && n.1 < if n.0.is_ipv4() { 32 } else { 128 } {
                lan.push(format!("{}/{}", network(n).0, n.1));
            }
        }
    }
    (dev, lan)
}

// ---------- overview ----------

pub fn installed(st: &State) -> bool {
    st.mock.is_some() || (Path::new("/usr/bin/wg").exists() && Path::new("/usr/bin/wg-quick").exists())
}

pub async fn overview(st: &'static State, sw: &'static software::State) -> WgOverview {
    let job = software::job(sw).filter(|j| j.title.contains("WireGuard"));
    let (forward_v4, forward_v6) = if st.mock.is_some() { (true, true) } else { (sysctl("net.ipv4.ip_forward"), sysctl("net.ipv6.conf.all.forwarding")) };
    let mut ov = WgOverview { installed: installed(st), forward_v4, forward_v6, job, ..Default::default() };
    let names = tunnel_names(st);
    for name in &names {
        if let Ok(t) = tunnel(st, name, forward_v4, forward_v6).await {
            ov.tunnels.push(t);
        }
    }
    ov.new_tunnel = suggestion(st, &names, &ov.tunnels).await;
    ov
}

async fn tunnel(st: &State, name: &str, forward_v4: bool, forward_v6: bool) -> Result<WgTunnel> {
    let conf = read_conf(st, name)?;
    let meta = read_meta(st, name);
    let live = live(st, name, &conf).await;
    let (nat_v4, nat_v6) = nat(st, &conf).await;
    let (p4, p6) = pools(&conf, &meta);
    let listen_port = live.as_ref().and_then(|l| l.listen_port).or_else(|| conf.interface_values("listenport").first().and_then(|p| p.parse().ok()));
    let public_key = match live.as_ref().map(|l| l.public_key.clone()).filter(|k| !k.is_empty()) {
        Some(k) => k,
        None => match conf.interface_values("privatekey").first() {
            Some(k) => pubkey(st, k).await.unwrap_or_default(),
            None => String::new(),
        },
    };
    let mut t = WgTunnel {
        name: name.to_string(),
        up: live.is_some(),
        enabled: systemctl_query(st, "is-enabled", name).await,
        public_key,
        listen_port,
        addresses: conf.interface_list("address"),
        nat_v4,
        nat_v6,
        settings: WgTunnelSettings {
            endpoint: meta.endpoint.clone(),
            port: listen_port.unwrap_or(0),
            dns: meta.dns.clone(),
            lan: meta.lan.clone(),
            pool_v4: p4.map(|p| format!("{}/{}", p.0, p.1)).unwrap_or_default(),
            pool_v6: p6.map(|p| format!("{}/{}", p.0, p.1)).unwrap_or_default(),
        },
        ..Default::default()
    };
    let v6 = has_v6(&conf) && p6.is_some();
    for p in conf.peers() {
        let stored = std::fs::read_to_string(st.client_path(name, &p.public_key)).ok();
        if v6 && stored.as_deref().is_some_and(|c| !Conf::parse(c).section_list("interface", "address").iter().any(|a| a.contains(':'))) {
            t.v4_only_configs += 1;
        }
        let (endpoint, handshake, rx, tx) = live.as_ref().and_then(|l| l.peers.get(&p.public_key).cloned()).unwrap_or_default();
        t.peers.push(WgPeer {
            name: meta.names.get(&p.public_key).cloned().or(p.name.clone()),
            allowed_ips: p.allowed_ips.clone(),
            endpoint,
            handshake,
            rx,
            tx,
            keepalive: p.keepalive,
            has_config: stored.is_some(),
            config_changed: meta.changed.contains(&p.public_key),
            full_tunnel: stored.map(|c| Conf::parse(&c).lines.iter().filter_map(|l| kv(l)).any(|(k, v)| k == "allowedips" && v.contains("0.0.0.0/0"))),
            public_key: p.public_key,
        });
    }
    if let Some(port) = listen_port {
        if ufw_blocks(st, port).await {
            t.warnings.push(format!("ufw is on and doesn't allow {port}/udp, so clients can't connect: sudo ufw allow {port}/udp"));
        }
    }
    if !t.peers.is_empty() && !forward_v4 && p4.is_some() {
        t.warnings.push("IPv4 forwarding is off: clients reach only this server (net.ipv4.ip_forward = 0).".into());
    }
    if p6.is_some() && !forward_v6 {
        t.warnings.push("IPv6 forwarding is off: clients' IPv6 goes no further than this server (net.ipv6.conf.all.forwarding = 0).".into());
    }
    if meta.endpoint.is_empty() {
        t.warnings.push("Set the public address clients connect to (Settings) before adding clients.".into());
    }
    Ok(t)
}

async fn suggestion(st: &State, names: &[String], tunnels: &[WgTunnel]) -> WgNewTunnel {
    let name = (0..100).map(|i| format!("wg{i}")).find(|n| !names.contains(n)).unwrap_or_default();
    let ports: Vec<u16> = tunnels.iter().filter_map(|t| t.listen_port).collect();
    let port = (51820..51900).find(|p| !ports.contains(p)).unwrap_or(51820);
    let used: Vec<String> = tunnels.iter().map(|t| t.settings.pool_v4.clone()).collect();
    let address_v4 = (8..250).map(|i| format!("10.{i}.0.1/24")).find(|a| !used.iter().any(|u| u.starts_with(&a[..a.find(".0.1").unwrap_or(0)]))).unwrap_or_else(|| "10.8.0.1/24".into());
    let (out_iface, _) = uplink(st).await;
    let endpoint = tunnels.iter().find_map(|t| (!t.settings.endpoint.is_empty()).then(|| t.settings.endpoint.clone())).unwrap_or_default();
    WgNewTunnel { name, port, address_v4, address_v6: String::new(), out_iface, nat_v4: true, endpoint, dns: vec![] }
}

// ---------- changes ----------

/// Write the config and, when the tunnel is up, hand it to the running interface. On a
/// failure the old file comes back.
async fn apply(st: &State, iface: &str, conf: &Conf) -> Result<()> {
    let path = st.conf(iface);
    let old = std::fs::read_to_string(&path).ok();
    if let Some(o) = &old {
        write_private(&st.store().join(format!("{iface}.conf.bak")), o)?;
    }
    write_private(&path, &conf.render())?;
    if st.mock.is_some() || !systemctl_query(st, "is-active", iface).await && live(st, iface, conf).await.is_none() {
        return Ok(());
    }
    let r = async {
        let out = Command::new("/usr/bin/wg-quick").args(["strip", iface]).output().await?;
        if !out.status.success() {
            bail!("wg-quick strip: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let tmp = st.store().join(format!("{iface}.stripped"));
        write_private(&tmp, &String::from_utf8_lossy(&out.stdout))?;
        let r = wg(st, &["syncconf", iface, &tmp.display().to_string()], None).await;
        let _ = std::fs::remove_file(&tmp);
        r.map(|_| ())
    }
    .await;
    if let Err(e) = r {
        if let Some(o) = old {
            write_private(&path, &o)?;
        }
        return Err(e.context("the running tunnel didn't take the change; the old config is back"));
    }
    Ok(())
}

/// wg-quick adds a route per AllowedIPs entry when it brings a tunnel up; `wg syncconf`
/// doesn't, so do the same for a peer added or removed while the tunnel runs.
async fn routes(st: &State, iface: &str, conf: &Conf, nets: &[String], add: bool) {
    if st.mock.is_some() || conf.interface_values("table").first().is_some_and(|t| t.eq_ignore_ascii_case("off")) {
        return;
    }
    for n in nets {
        let Some(p) = parse_net(n) else { continue };
        if p.1 == 0 {
            continue;
        }
        let fam = if p.0.is_ipv4() { "-4" } else { "-6" };
        let args: Vec<String> = vec![fam.into(), "route".into(), (if add { "replace" } else { "del" }).into(), n.clone(), "dev".into(), iface.into()];
        let _ = Command::new("ip").args(&args).output().await;
    }
}

fn client_config(private: &str, addresses: &[String], dns: &[String], server_key: &str, psk: Option<&str>, endpoint: &str, port: u16, allowed: &[String]) -> String {
    let host = if endpoint.contains(':') { format!("[{endpoint}]") } else { endpoint.to_string() };
    let mut s = format!("[Interface]\nPrivateKey = {private}\nAddress = {}\n", addresses.join(", "));
    if !dns.is_empty() {
        s += &format!("DNS = {}\n", dns.join(", "));
    }
    s += &format!("\n[Peer]\nPublicKey = {server_key}\n");
    if let Some(p) = psk {
        s += &format!("PresharedKey = {p}\n");
    }
    s += &format!("Endpoint = {host}:{port}\nAllowedIPs = {}\nPersistentKeepalive = 25\n", allowed.join(", "));
    s
}

fn qr(config: &str) -> String {
    use qrcode::render::svg;
    match qrcode::QrCode::with_error_correction_level(config.as_bytes(), qrcode::EcLevel::L) {
        Ok(code) => code.render::<svg::Color>().min_dimensions(260, 260).quiet_zone(true).dark_color(svg::Color("#000000")).light_color(svg::Color("#ffffff")).build(),
        Err(_) => String::new(),
    }
}

pub async fn add_peer(st: &'static State, iface: &str, name: &str, full_tunnel: bool) -> Result<WgClientConfig> {
    let name = name.trim();
    if !proto::validate::wg_peer_name(name) {
        bail!("use a name of up to 40 letters, digits, spaces, dots, dashes or underscores");
    }
    let _g = st.lock.lock().await;
    let mut conf = read_conf(st, iface)?;
    let mut meta = read_meta(st, iface);
    if meta.endpoint.is_empty() {
        bail!("set the address clients connect to first (Settings)");
    }
    let existing: Vec<String> = conf.peers().iter().map(|p| meta.names.get(&p.public_key).cloned().or(p.name.clone()).unwrap_or_default().to_lowercase()).collect();
    if existing.contains(&name.to_lowercase()) {
        bail!("there's already a client called {name}");
    }
    let t = tunnel(st, iface, true, true).await?;
    let port = t.listen_port.context("the tunnel has no ListenPort")?;
    let addresses = next_addresses(&conf, &meta)?;
    let private = genkey(st).await?;
    let public = pubkey(st, &private).await?;
    let psk = genpsk(st).await?;
    let server_key = if t.public_key.is_empty() { bail!("couldn't read the tunnel's public key") } else { t.public_key.clone() };
    let allowed: Vec<String> = if full_tunnel {
        let mut a = vec!["0.0.0.0/0".to_string()];
        if t.settings.pool_v6.is_empty() {
            // No IPv6 in the tunnel: still send IPv6 in so it can't leak around it.
            a.push("::/0".into());
        } else {
            a.push("::/0".into());
        }
        a
    } else {
        let mut a: Vec<String> = [t.settings.pool_v4.clone(), t.settings.pool_v6.clone()].into_iter().filter(|p| !p.is_empty()).collect();
        let lan = if meta.lan.is_empty() { uplink(st).await.1 } else { meta.lan.clone() };
        a.extend(lan);
        a
    };
    let config = client_config(&private, &addresses, &meta.dns, &server_key, Some(&psk), &meta.endpoint, port, &allowed);
    conf.add_peer(name, &public, &psk, &addresses);
    apply(st, iface, &conf).await?;
    routes(st, iface, &conf, &addresses, true).await;
    write_private(&st.client_path(iface, &public), &config)?;
    meta.names.insert(public.clone(), name.to_string());
    write_meta(st, iface, &meta)?;
    Ok(WgClientConfig { name: name.to_string(), qr_svg: qr(&config), config })
}

pub async fn remove_peer(st: &'static State, iface: &str, public_key: &str) -> Result<String> {
    if !proto::validate::wg_key(public_key) {
        bail!("invalid key");
    }
    let _g = st.lock.lock().await;
    let mut conf = read_conf(st, iface)?;
    let mut meta = read_meta(st, iface);
    let p = conf.remove_peer(public_key).context("no such peer")?;
    apply(st, iface, &conf).await?;
    routes(st, iface, &conf, &p.allowed_ips, false).await;
    let _ = std::fs::remove_file(st.client_path(iface, public_key));
    meta.changed.remove(public_key);
    let name = meta.names.remove(public_key).or(p.name).unwrap_or_else(|| "the client".into());
    write_meta(st, iface, &meta)?;
    Ok(format!("{name} removed from {iface}"))
}

pub async fn peer_config(st: &'static State, iface: &str, public_key: &str) -> Result<WgClientConfig> {
    if !proto::validate::wg_iface(iface) || !proto::validate::wg_key(public_key) {
        bail!("invalid tunnel or key");
    }
    let config = std::fs::read_to_string(st.client_path(iface, public_key)).context("Server Manager doesn't have this client's config")?;
    let _g = st.lock.lock().await;
    let mut meta = read_meta(st, iface);
    let name = meta.names.get(public_key).cloned().unwrap_or_else(|| "client".into());
    // Shown now, so the device can get it.
    if meta.changed.remove(public_key) {
        write_meta(st, iface, &meta)?;
    }
    Ok(WgClientConfig { name, qr_svg: qr(&config), config })
}

pub async fn settings(st: &'static State, iface: &str, s: &proto::WgTunnelSettings) -> Result<String> {
    let endpoint = s.endpoint.trim();
    if !endpoint.is_empty() && !proto::validate::endpoint_host(endpoint) {
        bail!("the address clients connect to must be a host name or IP address (no port)");
    }
    for d in &s.dns {
        if !proto::validate::ip(d) {
            bail!("{d:?} isn't an IP address");
        }
    }
    for n in &s.lan {
        if !proto::validate::ip_or_cidr(n) {
            bail!("{n:?} isn't a network like 192.168.1.0/24");
        }
    }
    for (p, v4) in [(&s.pool_v4, true), (&s.pool_v6, false)] {
        if !p.is_empty() && !parse_net(p).is_some_and(|n| n.0.is_ipv4() == v4 && n.1 >= if v4 { 8 } else { 48 } && n.1 < if v4 { 31 } else { 127 }) {
            bail!("{p:?} isn't a usable {} pool", if v4 { "IPv4 (/8–/30)" } else { "IPv6 (/48–/126)" });
        }
    }
    if s.port != 0 && s.port < 1024 {
        bail!("pick a port from 1024 up");
    }
    let _g = st.lock.lock().await;
    let mut conf = read_conf(st, iface)?;
    let mut meta = read_meta(st, iface);
    meta.endpoint = endpoint.to_string();
    meta.dns = s.dns.clone();
    meta.lan = s.lan.iter().map(|n| n.trim().to_string()).collect();
    meta.pool_v4 = s.pool_v4.trim().to_string();
    meta.pool_v6 = s.pool_v6.trim().to_string();
    let cur = conf.interface_values("listenport").first().and_then(|p| p.parse::<u16>().ok());
    if s.port != 0 && cur != Some(s.port) {
        conf.set_interface("ListenPort", &s.port.to_string());
        apply(st, iface, &conf).await?;
    }
    write_meta(st, iface, &meta)?;
    Ok(format!("{iface} settings saved"))
}

pub async fn action(st: &'static State, iface: &str, action: &str) -> Result<String> {
    if !proto::validate::wg_iface(iface) || !st.conf(iface).exists() {
        bail!("no such tunnel");
    }
    let (verb, done) = match action {
        "up" => ("start", "is up"),
        "down" => ("stop", "is down"),
        "restart" => ("restart", "restarted"),
        "enable" => ("enable", "starts at boot"),
        "disable" => ("disable", "no longer starts at boot"),
        _ => bail!("unknown action"),
    };
    if let Some(m) = &st.mock {
        let mut m = m.lock().unwrap();
        let list = if matches!(action, "enable" | "disable") { &mut m.enabled } else { &mut m.up };
        list.retain(|x| x != iface);
        if matches!(action, "up" | "restart" | "enable") {
            list.push(iface.into());
        }
        return Ok(format!("{iface} {done}"));
    }
    let out = Command::new("/usr/bin/systemctl").args([verb, &format!("wg-quick@{iface}")]).output().await?;
    if !out.status.success() {
        bail!("{} failed: {}", verb, String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(format!("{iface} {done}"))
}

pub async fn install(st: &'static State, sw: &'static software::State) -> Result<String> {
    if installed(st) && st.mock.is_none() {
        return Ok("WireGuard is already installed".into());
    }
    software::start(sw, "Install WireGuard", vec![software::apt_get(&["install", "wireguard-tools", "iptables"])]).await
}

/// A new tunnel: keys, addresses, IPv4 NAT out of `out_iface` and forwarding, set by its
/// own PostUp/PostDown so nothing else on the system changes; then started and enabled.
pub async fn create(st: &'static State, spec: &WgNewTunnel) -> Result<String> {
    let name = spec.name.trim();
    if !proto::validate::wg_iface(name) {
        bail!("tunnel names are 1–15 letters, digits, - or _ (like wg0)");
    }
    if !installed(st) {
        bail!("install WireGuard first");
    }
    if st.conf(name).exists() {
        bail!("{name} already exists");
    }
    if spec.port < 1024 {
        bail!("pick a port from 1024 up");
    }
    let v4 = parse_net(&spec.address_v4).filter(|n| n.0.is_ipv4() && (8..=30).contains(&n.1)).context("the IPv4 address needs a prefix, like 10.8.0.1/24")?;
    let v6 = if spec.address_v6.trim().is_empty() { None } else { Some(parse_net(&spec.address_v6).filter(|n| n.0.is_ipv6() && (48..=126).contains(&n.1)).context("the IPv6 address needs a prefix, like 2001:db8:1:2::1/64")?) };
    if network(v4).0 == v4.0 {
        bail!("give the server's own address in the network (10.8.0.1/24), not the network itself");
    }
    let out = spec.out_iface.trim();
    if spec.nat_v4 && !(1..=15).contains(&out.len()) || out.chars().any(|c| !(c.is_ascii_alphanumeric() || "_.-@".contains(c))) {
        bail!("pick the network interface the internet is on");
    }
    let endpoint = spec.endpoint.trim();
    if !endpoint.is_empty() && !proto::validate::endpoint_host(endpoint) {
        bail!("the address clients connect to must be a host name or IP address (no port)");
    }
    for d in &spec.dns {
        if !proto::validate::ip(d) {
            bail!("{d:?} isn't an IP address");
        }
    }
    let _g = st.lock.lock().await;
    let private = genkey(st).await?;
    let net4 = network(v4);
    let mut addresses = vec![format!("{}/{}", v4.0, v4.1)];
    if let Some(v6) = v6 {
        addresses.push(format!("{}/{}", v6.0, v6.1));
    }
    let mut up = vec!["sysctl -q -w net.ipv4.ip_forward=1".to_string()];
    let mut down = vec![];
    if v6.is_some() {
        up.push("sysctl -q -w net.ipv6.conf.all.forwarding=1".into());
    }
    up.push("iptables -I FORWARD -i %i -j ACCEPT; iptables -I FORWARD -o %i -j ACCEPT".into());
    down.push("iptables -D FORWARD -i %i -j ACCEPT; iptables -D FORWARD -o %i -j ACCEPT".into());
    if v6.is_some() {
        up.push("ip6tables -I FORWARD -i %i -j ACCEPT; ip6tables -I FORWARD -o %i -j ACCEPT".into());
        down.push("ip6tables -D FORWARD -i %i -j ACCEPT; ip6tables -D FORWARD -o %i -j ACCEPT".into());
    }
    if spec.nat_v4 {
        up.push(format!("iptables -t nat -A POSTROUTING -s {}/{} -o {out} -j MASQUERADE", net4.0, net4.1));
        down.push(format!("iptables -t nat -D POSTROUTING -s {}/{} -o {out} -j MASQUERADE", net4.0, net4.1));
    }
    let text = format!(
        "# Created by Server Manager. Peers below are added and removed from its WireGuard page;\n# other lines are left as they are.\n[Interface]\nAddress = {}\nListenPort = {}\nPrivateKey = {private}\nPostUp = {}\nPostDown = {}\n",
        addresses.join(", "),
        spec.port,
        up.join("; "),
        down.join("; ")
    );
    write_private(&st.conf(name), &text)?;
    let meta = Meta { endpoint: endpoint.to_string(), dns: spec.dns.clone(), ..Default::default() };
    write_meta(st, name, &meta)?;
    if let Err(e) = action(st, name, "up").await {
        let _ = std::fs::remove_file(st.conf(name));
        return Err(e.context("the tunnel didn't start, so its config was removed"));
    }
    action(st, name, "enable").await?;
    Ok(format!("{name} is up and starts at boot"))
}

/// Pick up client configs made by hand: every *.conf in `dir` whose [Peer] is this
/// tunnel and whose key belongs to one of its peers.
pub async fn import(st: &'static State, iface: &str, dir: &str) -> Result<String> {
    let dir = Path::new(dir.trim());
    if !dir.is_absolute() || dir.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        bail!("give the folder's full path, like /home/you/wireguard");
    }
    let _g = st.lock.lock().await;
    let conf = read_conf(st, iface)?;
    let mut meta = read_meta(st, iface);
    let t = tunnel(st, iface, true, true).await?;
    let peers = conf.peers();
    let mut found = 0;
    let mut skipped = 0;
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).with_context(|| format!("can't read {}", dir.display()))?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "conf")).collect();
    files.sort();
    for f in files.iter().take(500) {
        let Ok(md) = std::fs::symlink_metadata(f) else { continue };
        if !md.is_file() || md.len() > 16 * 1024 {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        let c = Conf::parse(&text);
        let Some(private) = c.interface_values("privatekey").into_iter().next() else { continue };
        let server = c.lines.iter().filter_map(|l| kv(l)).find(|(k, _)| k == "publickey").map(|(_, v)| v).unwrap_or_default();
        if !t.public_key.is_empty() && server != t.public_key {
            skipped += 1;
            continue;
        }
        let Ok(public) = pubkey(st, &private).await else { continue };
        if !peers.iter().any(|p| p.public_key == public) {
            skipped += 1;
            continue;
        }
        write_private(&st.client_path(iface, &public), &text)?;
        if !meta.names.contains_key(&public) && peers.iter().find(|p| p.public_key == public).is_some_and(|p| p.name.is_none()) {
            let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("client");
            if proto::validate::wg_peer_name(stem) {
                meta.names.insert(public.clone(), stem.to_string());
            }
        }
        // The endpoint clients already use is the right one to hand new clients.
        if meta.endpoint.is_empty() {
            if let Some(ep) = c.lines.iter().filter_map(|l| kv(l)).find(|(k, _)| k == "endpoint").map(|(_, v)| v) {
                let host = ep.rsplit_once(':').map(|(h, _)| h.trim_start_matches('[').trim_end_matches(']').to_string()).unwrap_or_default();
                if proto::validate::endpoint_host(&host) {
                    meta.endpoint = host;
                }
            }
        }
        found += 1;
    }
    write_meta(st, iface, &meta)?;
    let mut msg = match (found, skipped) {
        (0, 0) => format!("no client configs in {}", dir.display()),
        (0, s) => format!("none of the {s} configs in {} belong to {iface}'s peers", dir.display()),
        (n, 0) => format!("imported {n} client config{}", if n == 1 { "" } else { "s" }),
        (n, s) => format!("imported {n} client config{}; {s} other{} didn't match", if n == 1 { "" } else { "s" }, if s == 1 { "" } else { "s" }),
    };
    // Hand-made configs often stop at IPv4 although the tunnel has IPv6.
    if found > 0 && has_v6(&conf) {
        let mut conf = conf;
        let (n, _) = upgrade_v6(st, iface, &mut conf, &mut meta).await?;
        if n > 0 {
            msg += &format!("; {n} given IPv6");
        }
    }
    Ok(msg)
}

/// Give every stored client config without IPv6 an address: the IPv6 the server already
/// routes to that peer, else the pool address with the IPv4 address's last octet as its
/// host digits (…::13 for .13), which the server then routes to the peer too. Writes the
/// server config (if it changed) first, then the client configs. Returns (configs
/// changed, configs left as they were because no address could be found).
async fn upgrade_v6(st: &State, iface: &str, conf: &mut Conf, meta: &mut Meta) -> Result<(u32, u32)> {
    let (_, p6) = pools(conf, meta);
    let Some(p6) = p6.filter(|_| has_v6(conf)) else { return Ok((0, 0)) };
    let pool6 = format!("{}/{}", p6.0, p6.1);
    let mut used: Vec<IpAddr> = conf.interface_list("address").iter().chain(conf.peers().iter().flat_map(|p| p.allowed_ips.iter())).filter_map(|a| parse_net(a)).map(|(a, _)| a).collect();
    let mut writes: Vec<(PathBuf, String, String)> = vec![];
    let mut new_routes = vec![];
    let mut server_changed = false;
    let mut stuck = 0;
    for p in conf.peers() {
        let path = st.client_path(iface, &p.public_key);
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let own = p.allowed_ips.iter().filter_map(|a| parse_net(a)).find(|(a, len)| a.is_ipv6() && *len == 128 && contains(p6, *a)).map(|(a, _)| a);
        let v6 = match own {
            Some(a) => Some(a),
            None => {
                let octet = p.allowed_ips.iter().filter_map(|a| parse_net(a)).find_map(|(a, len)| match a {
                    IpAddr::V4(v) if len == 32 => Some(v.octets()[3] as u32),
                    _ => None,
                });
                octet.and_then(|n| v6_for(p6, n)).filter(|a| !used.contains(a))
            }
        };
        let Some(v6) = v6 else {
            stuck += 1;
            continue;
        };
        let Some(new) = client_with_v6(&text, v6, &pool6) else { continue };
        if own.is_none() {
            let mut allowed = p.allowed_ips.clone();
            allowed.push(format!("{v6}/128"));
            conf.set_peer(&p.public_key, "AllowedIPs", &allowed.join(", "));
            new_routes.push(format!("{v6}/128"));
            used.push(v6);
            server_changed = true;
        }
        writes.push((path, new, p.public_key.clone()));
    }
    if server_changed {
        apply(st, iface, conf).await?;
        routes(st, iface, conf, &new_routes, true).await;
    }
    for (path, text, key) in &writes {
        write_private(path, text)?;
        meta.changed.insert(key.clone());
    }
    write_meta(st, iface, meta)?;
    Ok((writes.len() as u32, stuck))
}

pub async fn add_v6(st: &'static State, iface: &str) -> Result<String> {
    let _g = st.lock.lock().await;
    let mut conf = read_conf(st, iface)?;
    let mut meta = read_meta(st, iface);
    if !has_v6(&conf) || pools(&conf, &meta).1.is_none() {
        bail!("{iface} has no IPv6: give it an IPv6 address or pool first");
    }
    let (n, stuck) = upgrade_v6(st, iface, &mut conf, &mut meta).await?;
    let mut msg = match n {
        0 => "every stored client config already has IPv6".to_string(),
        1 => "1 client config now has IPv6".to_string(),
        n => format!("{n} client configs now have IPv6"),
    };
    if stuck > 0 {
        msg += &format!("; {stuck} had no IPv4 address to match, or theirs was taken");
    }
    if n > 0 {
        msg += ". Each device needs its updated config.";
    }
    Ok(msg)
}

/// New keys for one peer in `conf` and the matching client config: its stored one with the
/// keys swapped, else a fresh full-tunnel one. Returns (new public key, client config).
async fn rekey_peer(st: &State, iface: &str, conf: &mut Conf, meta: &mut Meta, p: &PeerBlock, server_key: &str, port: u16) -> Result<(String, String)> {
    let private = genkey(st).await?;
    let public = pubkey(st, &private).await?;
    let psk = genpsk(st).await?;
    let config = match std::fs::read_to_string(st.client_path(iface, &p.public_key)) {
        Ok(old) => rekey_client(&old, Some(&private), Some(&psk), Some(server_key)),
        Err(_) => {
            if meta.endpoint.is_empty() {
                bail!("set the address clients connect to first (Settings)");
            }
            let addresses: Vec<String> = p.allowed_ips.iter().filter(|a| parse_net(a).is_some_and(|(a, l)| (a.is_ipv4() && l == 32) || (a.is_ipv6() && l == 128))).cloned().collect();
            if addresses.is_empty() {
                bail!("{} has no address of its own to put in a new config", meta.names.get(&p.public_key).or(p.name.as_ref()).map(String::as_str).unwrap_or("a client"));
            }
            client_config(&private, &addresses, &meta.dns, server_key, Some(&psk), &meta.endpoint, port, &["0.0.0.0/0".into(), "::/0".into()])
        }
    };
    conf.set_peer(&p.public_key, "PresharedKey", &psk);
    conf.set_peer(&p.public_key, "PublicKey", &public);
    if let Some(n) = meta.names.remove(&p.public_key).or(p.name.clone()) {
        meta.names.insert(public.clone(), n);
    }
    meta.changed.remove(&p.public_key);
    Ok((public, config))
}

pub async fn rotate_peer(st: &'static State, iface: &str, public_key: &str) -> Result<WgClientConfig> {
    if !proto::validate::wg_key(public_key) {
        bail!("invalid key");
    }
    let _g = st.lock.lock().await;
    let mut conf = read_conf(st, iface)?;
    let mut meta = read_meta(st, iface);
    let t = tunnel(st, iface, true, true).await?;
    let port = t.listen_port.context("the tunnel has no ListenPort")?;
    if t.public_key.is_empty() {
        bail!("couldn't read the tunnel's public key");
    }
    let p = conf.peers().into_iter().find(|p| p.public_key == public_key).context("no such client")?;
    let (public, config) = rekey_peer(st, iface, &mut conf, &mut meta, &p, &t.public_key, port).await?;
    apply(st, iface, &conf).await?;
    write_private(&st.client_path(iface, &public), &config)?;
    let _ = std::fs::remove_file(st.client_path(iface, public_key));
    write_meta(st, iface, &meta)?;
    let name = meta.names.get(&public).cloned().unwrap_or_else(|| "client".into());
    Ok(WgClientConfig { name, qr_svg: qr(&config), config })
}

/// A new server key. Every stored client config gets the new server key (and, with
/// `clients`, every client new keys of its own); those that change are marked until
/// shown, since each device needs its new config.
pub async fn rotate_server(st: &'static State, iface: &str, clients: bool) -> Result<String> {
    let _g = st.lock.lock().await;
    let mut conf = read_conf(st, iface)?;
    let mut meta = read_meta(st, iface);
    let port = conf.interface_values("listenport").first().and_then(|p| p.parse::<u16>().ok()).context("the tunnel has no ListenPort")?;
    let private = genkey(st).await?;
    let server_key = pubkey(st, &private).await?;
    conf.set_interface("PrivateKey", &private);
    let mut writes: Vec<(PathBuf, String)> = vec![];
    let mut removes: Vec<PathBuf> = vec![];
    let mut missing = 0;
    for p in conf.peers() {
        if clients {
            let (public, config) = rekey_peer(st, iface, &mut conf, &mut meta, &p, &server_key, port).await?;
            removes.push(st.client_path(iface, &p.public_key));
            writes.push((st.client_path(iface, &public), config));
            meta.changed.insert(public);
        } else {
            match std::fs::read_to_string(st.client_path(iface, &p.public_key)) {
                Ok(old) => {
                    writes.push((st.client_path(iface, &p.public_key), rekey_client(&old, None, None, Some(&server_key))));
                    meta.changed.insert(p.public_key.clone());
                }
                Err(_) => missing += 1,
            }
        }
    }
    apply(st, iface, &conf).await?;
    for r in &removes {
        let _ = std::fs::remove_file(r);
    }
    for (path, text) in &writes {
        write_private(path, text)?;
    }
    write_meta(st, iface, &meta)?;
    let mut msg = format!("{iface} has a new key{}", if clients { " and so does every client" } else { "" });
    if !writes.is_empty() {
        msg += &format!("; {} client config{} updated, each device needs its new one", writes.len(), if writes.len() == 1 { "" } else { "s" });
    }
    if missing > 0 {
        msg += &format!("; {missing} client{} without a stored config can't connect until set up again", if missing == 1 { "" } else { "s" });
    }
    Ok(msg)
}

// ---------- mock ----------

/// A tunnel laid out like a hand-built one: no Address, numbered peers with the same
/// digits in IPv4 and IPv6, IPv4 NAT, a routed IPv6 /64; a few stored client configs
/// and a folder of hand-made ones to import.
fn mock_seed(dir: &Path) -> Result<()> {
    let key = |i: u32| {
        let mut b = [0u8; 32];
        for (j, c) in b.chunks_mut(4).enumerate() {
            c.copy_from_slice(&crc32fast::hash(format!("mock{i}-{j}").as_bytes()).to_le_bytes());
        }
        base64(&b)
    };
    let mock = State { dir: dir.to_path_buf(), mock: Some(Mutex::new(MockState::default())), lock: Default::default() };
    let rt_pub = |k: &str| {
        let mut b = [0u8; 32];
        for (i, chunk) in b.chunks_mut(4).enumerate() {
            chunk.copy_from_slice(&crc32fast::hash(format!("{i}{k}").as_bytes()).to_le_bytes());
        }
        base64(&b)
    };
    let server_priv = key(0);
    let server_pub = rt_pub(&server_priv);
    let mut s = format!("[Interface]\nListenPort = 51999\nPrivateKey = {server_priv}\nPostUp = iptables -t nat -A POSTROUTING -s 10.10.10.0/24 -o enp1s0 -j MASQUERADE\nPostDown = iptables -t nat -D POSTROUTING -s 10.10.10.0/24 -o enp1s0 -j MASQUERADE\n");
    let names = ["", "", "", "laptop", "", "", "", "", ""];
    let hand = dir.join("hand-made");
    std::fs::create_dir_all(&hand)?;
    for n in 11..=19u32 {
        let private = key(n);
        let public = rt_pub(&private);
        let label = names[(n - 11) as usize];
        if !label.is_empty() {
            s += &format!("\n# {label}");
        }
        // The last one was added by hand without IPv6.
        let v6 = if n == 19 { String::new() } else { format!(", 2001:db8:10::{n}/128") };
        s += &format!("\n[Peer]\nPublicKey = {public}\nAllowedIPs = 10.10.10.{n}/32{v6}\n");
        let c = format!("[Interface]\nPrivateKey = {private}\nAddress = 10.10.10.{n}/24\n\n[Peer]\nPublicKey = {server_pub}\nEndpoint = vpn.example.com:51999\nAllowedIPs = 0.0.0.0/0\n");
        std::fs::write(hand.join(format!("client{}.conf", n - 10)), c)?;
    }
    write_private(&mock.conf("wg0"), &s)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HAND_BUILT: &str = "[Interface]\nListenPort = 51999\nPrivateKey = x\nPostUp = iptables -t nat -A POSTROUTING -s 10.10.10.0/24 -o enp1s0 -j MASQUERADE\n\n[Peer]\nPublicKey = AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\nAllowedIPs = 10.10.10.11/32, 2001:db8:10::11/128\n\n### Client phone\n[Peer]\nPublicKey = BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=\nAllowedIPs = 10.10.10.12/32\nAllowedIPs = 2001:db8:10::12/128\nPersistentKeepalive = 25\n";

    #[test]
    fn parses_peers() {
        let c = Conf::parse(HAND_BUILT);
        let p = c.peers();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].name, None);
        assert_eq!(p[1].name.as_deref(), Some("phone"));
        assert_eq!(p[1].allowed_ips, ["10.10.10.12/32", "2001:db8:10::12/128"]);
        assert_eq!(p[1].keepalive, Some(25));
        assert_eq!(c.interface_values("listenport"), ["51999"]);
        for (l, n) in [("### Client laptop", "laptop"), ("# Name = tablet", "tablet"), ("### begin desk ###", "desk"), ("# my phone", "my phone"), ("# PublicKey = x", "")] {
            assert_eq!(comment_name(l).unwrap_or_default(), n, "{l}");
        }
    }

    #[test]
    fn allocates_like_the_existing_peers() {
        let c = Conf::parse(HAND_BUILT);
        let m = Meta::default();
        let (p4, p6) = pools(&c, &m);
        assert_eq!(p4, Some(("10.10.10.0".parse().unwrap(), 24)));
        assert_eq!(p6, Some(("2001:db8:10::".parse().unwrap(), 64)));
        assert_eq!(next_addresses(&c, &m).unwrap(), ["10.10.10.13/32", "2001:db8:10::13/128"]);
        // A tunnel with its own Address: carries on from the highest peer, skipping the server.
        let c = Conf::parse("[Interface]\nAddress = 10.8.0.1/24, fd00:8::1/64\n");
        assert_eq!(next_addresses(&c, &m).unwrap(), ["10.8.0.2/32", "fd00:8::2/128"]);
        let m = Meta { pool_v4: "10.9.0.0/30".into(), ..Default::default() };
        let c = Conf::parse("[Interface]\n[Peer]\nPublicKey = x\nAllowedIPs = 10.9.0.2/32\n");
        assert!(next_addresses(&c, &m).is_err() || next_addresses(&c, &m).unwrap() == ["10.9.0.1/32"]);
    }

    #[test]
    fn edits_in_place() {
        let mut c = Conf::parse(HAND_BUILT);
        c.add_peer("tablet", "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=", "PSK", &["10.10.10.13/32".into()]);
        assert!(c.render().ends_with("PersistentKeepalive = 25\n\n### Client tablet\n[Peer]\nPublicKey = CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=\nPresharedKey = PSK\nAllowedIPs = 10.10.10.13/32\n"));
        assert_eq!(c.peers()[2].name.as_deref(), Some("tablet"));
        // Removing the named middle peer takes its comment along and nothing else.
        c.remove_peer("BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=").unwrap();
        let r = c.render();
        assert!(!r.contains("phone") && !r.contains("BBBB") && r.contains("AAAA") && r.contains("### Client tablet") && r.contains("PostUp = iptables"), "{r}");
        assert!(!r.contains("\n\n\n"), "{r}");
        c.remove_peer("CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=").unwrap();
        assert!(!c.render().contains("tablet") && !c.render().ends_with("\n\n"));
        c.set_interface("ListenPort", "51820");
        assert!(c.render().contains("ListenPort = 51820\n") && !c.render().contains("51999"));
    }

    #[test]
    fn v6_numbering() {
        let p = ("2001:db8:10::".parse().unwrap(), 64);
        assert_eq!(v6_for(p, 20).unwrap().to_string(), "2001:db8:10::20");
        assert_eq!(v6_for(p, 255).unwrap().to_string(), "2001:db8:10::255");
        assert_eq!(v4_for(("10.0.0.0".parse().unwrap(), 24), 255), None);
        assert_eq!(base64(&[0u8; 32]).len(), 44);
        assert!(proto::validate::wg_key(&base64(&[7u8; 32])));
    }

    #[test]
    fn client_configs() {
        let c = client_config("PRIV", &["10.10.10.20/32".into(), "2001:db8:10::20/128".into()], &[], "SERVER", Some("PSK"), "2001:db8::1", 51999, &["0.0.0.0/0".into(), "::/0".into()]);
        assert!(c.contains("Address = 10.10.10.20/32, 2001:db8:10::20/128\n") && c.contains("Endpoint = [2001:db8::1]:51999\n") && !c.contains("DNS"));
        assert!(qr(&c).starts_with("<?xml") || qr(&c).starts_with("<svg"));
    }

    const HAND_MADE: &str = "[Interface]\nPrivateKey = OLDPRIV\nAddress = 10.10.10.13/24\n\n[Peer]\nPublicKey = SERVER\nEndpoint = vpn.example.com:51999\nAllowedIPs = 0.0.0.0/0\n";

    #[test]
    fn hand_made_configs_get_ipv6() {
        let v6: IpAddr = "2001:db8:10::13".parse().unwrap();
        let c = client_with_v6(HAND_MADE, v6, "2001:db8:10::/64").unwrap();
        assert!(c.contains("Address = 10.10.10.13/24, 2001:db8:10::13/128\n"), "{c}");
        assert!(c.contains("AllowedIPs = 0.0.0.0/0, ::/0\n") && c.contains("Endpoint = vpn.example.com:51999\n"));
        // Already has IPv6: left alone.
        assert!(client_with_v6(&c, v6, "2001:db8:10::/64").is_none());
        // Split tunnel: the IPv6 pool joins what goes through the tunnel.
        let split = HAND_MADE.replace("0.0.0.0/0", "10.10.10.0/24, 192.168.1.0/24");
        assert!(client_with_v6(&split, v6, "2001:db8:10::/64").unwrap().contains("AllowedIPs = 10.10.10.0/24, 192.168.1.0/24, 2001:db8:10::/64\n"));
        // Last octet as the IPv6 host digits.
        assert_eq!(v6_for(parse_net("2001:db8:10::/64").unwrap(), 13), Some(v6));
        assert!(has_v6(&Conf::parse(HAND_BUILT)) && !has_v6(&Conf::parse("[Interface]\nListenPort = 1\n\n[Peer]\nPublicKey = A\nAllowedIPs = 10.0.0.2/32\n")));
    }

    #[test]
    fn new_keys_swap_only_the_keys() {
        let c = rekey_client(HAND_MADE, Some("NEWPRIV"), Some("NEWPSK"), Some("NEWSERVER"));
        assert_eq!(c, "[Interface]\nPrivateKey = NEWPRIV\nAddress = 10.10.10.13/24\n\n[Peer]\nPublicKey = NEWSERVER\nEndpoint = vpn.example.com:51999\nAllowedIPs = 0.0.0.0/0\nPresharedKey = NEWPSK\n");
        let mut s = Conf::parse(HAND_BUILT);
        let old = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        assert!(s.set_peer(old, "PresharedKey", "PSK1") && s.set_peer(old, "PublicKey", "NEWKEY"));
        assert!(s.set_peer("NEWKEY", "AllowedIPs", "10.10.10.11/32, 2001:db8:10::11/128"));
        let r = s.render();
        assert!(r.contains("PublicKey = NEWKEY\nAllowedIPs = 10.10.10.11/32, 2001:db8:10::11/128\nPresharedKey = PSK1\n"), "{r}");
        // The phone's two AllowedIPs lines become one.
        let phone = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
        s.set_peer(phone, "AllowedIPs", "10.10.10.12/32, 2001:db8:10::12/128");
        assert_eq!(s.peers()[1].allowed_ips, ["10.10.10.12/32", "2001:db8:10::12/128"]);
        assert_eq!(s.render().matches("AllowedIPs").count(), 2);
        assert!(s.render().contains("### Client phone\n[Peer]"));
    }
}
