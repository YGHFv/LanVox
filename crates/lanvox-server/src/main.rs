use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::PathBuf,
    time::Duration,
};

use clap::{ArgAction, Parser, Subcommand, ValueEnum};
use lanvox_proto::{NetworkMode, RoomTicket};
use lanvox_server::relay::RelayV2Server;
use lanvox_server::{
    router, sfu::SfuRelayServer, state::build_env_easytier_groups, ServerConfig, ServerState,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tracing::info;

#[derive(Debug, Parser)]
#[command(
    name = "lanvox-server",
    version,
    about = "LanVox self-hosted account and room collaboration API"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliMode {
    Easytier,
    Tailscale,
    Docker,
}

impl From<CliMode> for NetworkMode {
    fn from(value: CliMode) -> Self {
        match value {
            CliMode::Easytier => NetworkMode::EasyTier,
            CliMode::Tailscale => NetworkMode::Tailscale,
            CliMode::Docker => NetworkMode::Docker,
        }
    }
}

#[derive(Debug, Subcommand)]
// Parsed once at process startup; keeping clap's flat argument structure avoids
// heap indirection for a short-lived command value outside the packet path.
#[allow(clippy::large_enum_variant)]
enum Commands {
    /// Start the account/room API, optionally with a bounded UDP media relay.
    Serve {
        #[arg(long, env = "LANVOX_BIND_ADDR", default_value = "0.0.0.0:19443")]
        bind_addr: SocketAddr,
        #[arg(long, env = "LANVOX_DATA_DIR", default_value_os_t = default_data_dir())]
        data_dir: PathBuf,
        /// Public HTTP(S) API URL advertised to clients (put TLS at a reverse proxy).
        #[arg(long, env = "LANVOX_SERVER_URL")]
        server_url: Option<String>,
        #[arg(long, env = "LANVOX_ASSIST_EASYTIER_RELAY", default_value = "")]
        assist_easytier_relay: String,
        /// Additional comma/semicolon/newline-separated EasyTier bootstrap URLs.
        #[arg(long, env = "LANVOX_ASSIST_EASYTIER_RELAYS", default_value = "")]
        assist_easytier_relays: String,
        /// Seed groups as a JSON array or Name[|Region[|Role]]=url1,url2;Name2=url3.
        #[arg(long, env = "LANVOX_EASYTIER_NODE_GROUPS", default_value = "")]
        easytier_node_groups: String,
        #[arg(long, env = "LANVOX_ASSIST_TAILSCALE_CONTROL_URL", default_value = "")]
        assist_tailscale_control_url: String,
        #[arg(long, env = "LANVOX_SFU_ENDPOINT", default_value = "")]
        sfu_endpoint: String,
        /// Optional UDP relay listener. Unset means no UDP socket is opened.
        /// Registration is unauthenticated; restrict access using an overlay/firewall.
        #[arg(long, env = "LANVOX_SFU_BIND")]
        sfu_bind: Option<SocketAddr>,
        /// Authenticated LVSF v2 userspace listener; distinct from legacy v1.
        #[arg(long, env = "LANVOX_RELAY_V2_BIND")]
        relay_v2_bind: Option<SocketAddr>,
        #[arg(long, env = "LANVOX_RELAY_V2_ENDPOINT", default_value = "")]
        relay_v2_endpoint: String,
        #[arg(long, env = "LANVOX_TOKEN_TTL_SECONDS", default_value_t = 3600)]
        token_ttl_seconds: u64,
        /// Additional allowed browser origins, separated by commas.
        #[arg(long, env = "LANVOX_CORS_ALLOWED_ORIGINS", value_delimiter = ',')]
        cors_allowed_origins: Vec<String>,
        /// Advertise the configured external relay; does not launch EasyTier.
        #[arg(long, env = "LANVOX_ENABLE_EASYTIER_RELAY", default_value_t = true, action = ArgAction::Set)]
        enable_easytier_relay: bool,
        /// Advertise the SFU endpoint and permit an explicitly configured UDP relay.
        #[arg(long, env = "LANVOX_ENABLE_MEDIA_SFU", default_value_t = true, action = ArgAction::Set)]
        enable_media_sfu: bool,
        /// Reserved data-plane tuning, retained for existing Compose configurations.
        #[arg(long, env = "LANVOX_MAX_STREAM_BITRATE_KBPS", default_value_t = 15000)]
        max_stream_bitrate_kbps: u32,
    },
    /// Generate a real lanvox://v1/... room invitation.
    Invite {
        #[arg(long, default_value = "LanVox Room")]
        name: String,
        #[arg(long, value_enum, default_value_t = CliMode::Docker)]
        mode: CliMode,
        #[arg(long)]
        sfu_addr: Option<String>,
        #[arg(long = "peer")]
        bootstrap_peers: Vec<String>,
    },
    /// Probe the live HTTP /healthz endpoint (nonzero exit on failure).
    Healthcheck {
        #[arg(long, env = "LANVOX_BIND_ADDR", default_value = "127.0.0.1:19443")]
        bind_addr: SocketAddr,
    },
}

fn default_data_dir() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from("data")
    } else {
        PathBuf::from("/var/lib/lanvox")
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "lanvox_server=info".into()),
        )
        .init();

    match Cli::parse().command {
        Commands::Serve {
            bind_addr,
            data_dir,
            server_url,
            assist_easytier_relay,
            assist_easytier_relays,
            easytier_node_groups,
            assist_tailscale_control_url,
            sfu_endpoint,
            sfu_bind,
            relay_v2_bind,
            relay_v2_endpoint,
            token_ttl_seconds,
            cors_allowed_origins,
            enable_easytier_relay,
            enable_media_sfu,
            max_stream_bitrate_kbps,
        } => {
            if relay_v2_bind.is_some() == relay_v2_endpoint.is_empty()
                || (relay_v2_bind.is_some() && relay_v2_bind == sfu_bind)
            {
                return Err(io::Error::new(io::ErrorKind::InvalidInput,
                    "LVSF v2 requires both --relay-v2-bind and --relay-v2-endpoint, with a listener distinct from v1").into());
            }
            let listener = TcpListener::bind(bind_addr).await?;
            let bound_address = listener.local_addr()?;
            let config = ServerConfig {
                server_url: server_url.unwrap_or_else(|| {
                    format!("http://{}", loopback_if_unspecified(bound_address))
                }),
                assist_easytier_groups: if enable_easytier_relay {
                    build_env_easytier_groups(
                        &assist_easytier_relay,
                        &assist_easytier_relays,
                        &easytier_node_groups,
                    )?
                } else {
                    Vec::new()
                },
                assist_easytier_relay: if enable_easytier_relay {
                    assist_easytier_relay
                } else {
                    String::new()
                },
                assist_tailscale_control_url,
                sfu_endpoint: if enable_media_sfu {
                    sfu_endpoint
                } else {
                    String::new()
                },
                relay_v2_endpoint,
                token_ttl: Duration::from_secs(token_ttl_seconds),
                allowed_origins: cors_allowed_origins,
            };
            let state = ServerState::open(&data_dir, config).await?;
            let mut relay_v2 = match relay_v2_bind {
                Some(address) => {
                    Some(RelayV2Server::bind(address, state.relay_v2_provisions()).await?)
                }
                None => None,
            };
            let mut relay = if enable_media_sfu {
                match sfu_bind {
                    Some(address) => {
                        let relay = SfuRelayServer::bind(address).await?;
                        info!(address = %relay.local_addr(), "Optional UDP media relay listening; restrict access to trusted networks");
                        Some(relay)
                    }
                    None => None,
                }
            } else {
                None
            };
            info!(address = %listener.local_addr()?, data_dir = %data_dir.display(), max_stream_bitrate_kbps, "LanVox collaboration HTTP API listening");
            let result = axum::serve(listener, router(state))
                .with_graceful_shutdown(shutdown_signal())
                .await;
            if let Some(relay) = &mut relay {
                relay.shutdown().await?;
            }
            if let Some(relay) = &mut relay_v2 {
                relay.shutdown().await?;
            }
            result?;
            info!("LanVox server shut down cleanly");
        }
        Commands::Invite {
            name,
            mode,
            sfu_addr,
            bootstrap_peers,
        } => {
            let mode: NetworkMode = mode.into();
            if mode == NetworkMode::Docker {
                return Err(io::Error::new(io::ErrorKind::InvalidInput,
                    "Docker LVSF v2 requires a provisioned room: create it through the HTTP API or LanVox client; offline random invites cannot register with the relay").into());
            }
            let mut ticket = RoomTicket::generate(mode, name);
            ticket.sfu_addr = sfu_addr;
            ticket.bootstrap_peers = bootstrap_peers;
            println!("{}", ticket.to_uri()?);
        }
        Commands::Healthcheck { bind_addr } => {
            healthcheck(loopback_if_unspecified(bind_addr)).await?;
            println!("ok");
        }
    }
    Ok(())
}

fn loopback_if_unspecified(mut address: SocketAddr) -> SocketAddr {
    if address.ip().is_unspecified() {
        address.set_ip(match address.ip() {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
        });
    }
    address
}

async fn healthcheck(address: SocketAddr) -> io::Result<()> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut stream = TcpStream::connect(address).await?;
        stream
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await?;
        let mut response = Vec::new();
        stream.take(16 * 1024).read_to_end(&mut response).await?;
        if !response.starts_with(b"HTTP/1.1 200 ") {
            return Err(io::Error::other("HTTP /healthz probe failed"));
        }
        Ok(())
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "HTTP healthcheck timed out"))?
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install SIGTERM handler");
        tokio::select! {
            result = tokio::signal::ctrl_c() => {
                if let Err(error) = result { tracing::error!(%error, "Ctrl-C handler failed"); }
            }
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::error!(%error, "Ctrl-C handler failed");
    }
}
