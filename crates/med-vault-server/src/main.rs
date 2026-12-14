use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use med_vault::Vault;
use med_vault_server::{ServerState, serve_on_listener};
use tokio::net::TcpListener;

#[derive(Debug, Parser)]
#[command(
    name = "med-vault-server",
    about = "Zero-cloud pure-Rust medical image & ROI provenance server"
)]
struct Args {
    #[arg(long, env = "MED_VAULT_DATA_DIR", default_value = "./vault-data")]
    data_dir: PathBuf,
    #[arg(long, env = "MED_VAULT_BIND", default_value = "127.0.0.1:8080")]
    bind: SocketAddr,
    #[arg(long, env = "MED_VAULT_ADMIN_TOKEN")]
    admin_token: Option<String>,
    #[arg(long, env = "MED_VAULT_HUB_DIR")]
    hub_dir: Option<PathBuf>,
}

fn resolve_hub_dir(configured: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(dir) = configured {
        return Some(dir);
    }
    let default_dist = PathBuf::from("./apps/hub/dist");
    if default_dist.join("index.html").is_file() {
        return Some(default_dist);
    }
    None
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    if let Err(err) = run(args).await {
        eprintln!("med-vault-server error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    let vault = Arc::new(Vault::open(&args.data_dir)?);
    if let Some(token) = vault.ensure_bootstrap_admin(args.admin_token.as_deref())? {
        println!("Initialized bootstrap admin token: {token}");
    }
    let hub_dir = resolve_hub_dir(args.hub_dir);
    let listener = TcpListener::bind(args.bind).await?;
    let bound = listener.local_addr()?;
    println!(
        "med-vault-server listening on http://{bound} (data_dir={}, hub_dir={})",
        args.data_dir.display(),
        hub_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "disabled".to_string())
    );
    let state = ServerState::new(vault).with_hub_dir(hub_dir);
    serve_on_listener(listener, state).await?;
    Ok(())
}
