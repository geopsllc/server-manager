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
    /// Address to listen on. Bind to your LAN/VPN address; it is not meant for the internet.
    #[arg(long, env = "SM_LISTEN", default_value = "0.0.0.0:9443")]
    listen: SocketAddr,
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

    match tls {
        Some((cert, key)) => {
            let cfg = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await?;
            info!(addr = %args.listen, "listening (https)");
            axum_server::bind_rustls(args.listen, cfg).serve(svc).await?;
        }
        None => {
            warn!(addr = %args.listen, "listening over plain HTTP: development only");
            let listener = tokio::net::TcpListener::bind(args.listen).await?;
            axum::serve(listener, svc).await?;
        }
    }
    Ok(())
}
