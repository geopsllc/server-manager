//! server-manager-web: serves the UI and JSON API. Runs as the unprivileged
//! `server-manager` user. Anything needing root goes to the agent; metrics
//! that any user can read (/proc, /sys) are collected here directly.

mod api;
mod metrics;
mod static_files;

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Result;
use clap::Parser;
use tracing::{info, warn};

#[derive(Parser, Debug, Clone)]
#[command(version, about)]
pub struct Args {
    /// Addresses to listen on, comma separated. `[::]:9443` takes IPv4 and IPv6 on every
    /// interface; bind to your LAN/VPN addresses instead to keep it off others, e.g.
    /// `192.168.1.10:9443,[2001:db8::10]:9443`. It is not meant for the internet.
    #[arg(long, env = "SM_LISTEN", default_value = "[::]:9443")]
    listen: String,
    /// Agent socket.
    #[arg(long, env = "SM_AGENT_SOCKET", default_value = proto::DEFAULT_AGENT_SOCKET)]
    agent_socket: String,
    /// TLS certificate (PEM). Without --tls-cert/--tls-key the server runs plain HTTP (dev only).
    #[arg(long, env = "SM_TLS_CERT")]
    tls_cert: Option<String>,
    #[arg(long, env = "SM_TLS_KEY")]
    tls_key: Option<String>,
}

pub struct App {
    pub agent_socket: String,
    /// Cookies get `Secure` when serving TLS.
    pub secure_cookies: bool,
    pub metrics: metrics::Metrics,
}

#[tokio::main]
async fn main() -> Result<()> {
    // Under systemd the journal adds the time, and colour codes would end up in it.
    let journal = std::env::var_os("JOURNAL_STREAM").is_some();
    let log = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(!journal);
    if journal { log.without_time().init() } else { log.init() }
    let args = Args::parse();
    let tls = args.tls_cert.clone().zip(args.tls_key.clone());

    let app = Arc::new(App {
        agent_socket: args.agent_socket.clone(),
        secure_cookies: tls.is_some(),
        metrics: metrics::Metrics::start(),
    });
    let router = api::router(app.clone()).fallback(static_files::serve);
    let svc = router.into_make_service_with_connect_info::<SocketAddr>();

    let addrs = parse_listen(&args.listen)?;
    let cfg = match &tls {
        Some((cert, key)) => Some(axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await?),
        None => None,
    };
    let mut servers = tokio::task::JoinSet::new();
    for addr in addrs {
        let (listener, addr) = bind(addr)?;
        let svc = svc.clone();
        match cfg.clone() {
            Some(cfg) => {
                info!(%addr, "listening (https)");
                servers.spawn(async move { axum_server::from_tcp_rustls(listener, cfg).serve(svc).await.map_err(anyhow::Error::from) });
            }
            None => {
                warn!(%addr, "listening over plain HTTP: development only");
                let listener = tokio::net::TcpListener::from_std(listener)?;
                servers.spawn(async move { axum::serve(listener, svc).await.map_err(anyhow::Error::from) });
            }
        }
    }
    // Servers only end on an error; one failing stops the service so systemd restarts it.
    while let Some(r) = servers.join_next().await {
        r??;
    }
    Ok(())
}

/// "a:port, b:port" → addresses (at least one, no repeats).
fn parse_listen(s: &str) -> Result<Vec<SocketAddr>> {
    let mut out: Vec<SocketAddr> = vec![];
    for part in s.split([',', ' ']).map(str::trim).filter(|p| !p.is_empty()) {
        let a: SocketAddr = part.parse().map_err(|_| anyhow::anyhow!("SM_LISTEN: {part:?} isn't an address:port like 192.168.1.10:9443 or [::]:9443"))?;
        if !out.contains(&a) {
            out.push(a);
        }
    }
    anyhow::ensure!(!out.is_empty(), "SM_LISTEN is empty");
    Ok(out)
}

/// A listening socket. `[::]` is made dual-stack explicitly (IPv4 arrives as
/// ::ffff:a.b.c.d), whatever net.ipv6.bindv6only says; on a kernel without IPv6 it
/// falls back to 0.0.0.0 on the same port.
fn bind(addr: SocketAddr) -> Result<(std::net::TcpListener, SocketAddr)> {
    use socket2::{Domain, Protocol, Socket, Type};
    let open = |addr: SocketAddr| -> std::io::Result<std::net::TcpListener> {
        let sock = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
        if addr.is_ipv6() {
            sock.set_only_v6(!addr.ip().is_unspecified())?;
        }
        sock.set_reuse_address(true)?;
        sock.bind(&addr.into())?;
        sock.listen(1024)?;
        sock.set_nonblocking(true)?;
        Ok(sock.into())
    };
    match open(addr) {
        Ok(l) => Ok((l, addr)),
        Err(e) if addr.is_ipv6() && addr.ip().is_unspecified() && e.raw_os_error() == Some(libc_eafnosupport()) => {
            let v4 = SocketAddr::from(([0, 0, 0, 0], addr.port()));
            warn!(%addr, "IPv6 is off in this kernel; listening on IPv4 only");
            Ok((open(v4)?, v4))
        }
        Err(e) => Err(anyhow::anyhow!("can't listen on {addr}: {e}")),
    }
}

/// EAFNOSUPPORT (97 on Linux, 47 on macOS).
const fn libc_eafnosupport() -> i32 {
    if cfg!(target_os = "linux") { 97 } else { 47 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listen_lists() {
        assert_eq!(parse_listen("[::]:9443").unwrap(), vec!["[::]:9443".parse::<SocketAddr>().unwrap()]);
        assert_eq!(parse_listen("192.168.1.10:9443, [2001:db8::10]:9443,192.168.1.10:9443").unwrap().len(), 2);
        assert!(parse_listen("").is_err() && parse_listen("9443").is_err() && parse_listen("0.0.0.0").is_err());
    }

    #[test]
    fn dual_stack_takes_ipv4() {
        let (l, _) = bind("[::1]:0".parse().unwrap()).unwrap();
        drop(l);
        // [::] on an ephemeral port: an IPv4 client reaches it.
        let (l, _) = bind("[::]:0".parse().unwrap()).unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
    }
}
