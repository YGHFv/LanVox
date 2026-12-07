use std::net::SocketAddr;

use clap::{Parser, Subcommand, ValueEnum};
use lanvox_proto::{NetworkMode, RoomTicket};
use tracing::info;

#[derive(Debug, Parser)]
#[command(name = "lanvox-server", version, about = "LanVox self-hosted SFU & relay server")]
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
enum Commands {
    /// 启动信令 + SFU + 可选 EasyTier 中继服务
    Serve {
        #[arg(long, env = "LANVOX_BIND_ADDR", default_value = "0.0.0.0:19443")]
        bind_addr: SocketAddr,
        #[arg(long, env = "LANVOX_ENABLE_EASYTIER_RELAY", default_value_t = true)]
        enable_easytier_relay: bool,
        #[arg(long, env = "LANVOX_ENABLE_MEDIA_SFU", default_value_t = true)]
        enable_media_sfu: bool,
        #[arg(long, env = "LANVOX_MAX_STREAM_BITRATE_KBPS", default_value_t = 15000)]
        max_stream_bitrate_kbps: u32,
    },
    /// 生成房间邀请码（lanvox://v1/...）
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
    /// Docker HEALTHCHECK 探针
    Healthcheck,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "lanvox_server=info".into()),
        )
        .init();

    let cli = Cli::parse();

    match cli.command {
        Commands::Serve {
            bind_addr,
            enable_easytier_relay,
            enable_media_sfu,
            max_stream_bitrate_kbps,
        } => {
            info!(
                %bind_addr,
                enable_easytier_relay,
                enable_media_sfu,
                max_stream_bitrate_kbps,
                "LanVox server starting (Phase 3 SFU/Relay runtime scaffold)"
            );
            tokio::signal::ctrl_c().await?;
            info!("LanVox server shutting down cleanly");
        }
        Commands::Invite {
            name,
            mode,
            sfu_addr,
            bootstrap_peers,
        } => {
            let mut ticket = RoomTicket::generate(mode.into(), name);
            ticket.sfu_addr = sfu_addr;
            ticket.bootstrap_peers = bootstrap_peers;
            let uri = ticket.to_uri()?;
            println!("{uri}");
        }
        Commands::Healthcheck => {
            println!("ok");
        }
    }

    Ok(())
}
