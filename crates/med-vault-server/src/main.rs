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
    let listener = TcpListener::bind(args.bind).await?;
    let bound = listener.local_addr()?;
    println!(
        "med-vault-server listening on http://{bound} (data_dir={})",
        args.data_dir.display()
    );
    serve_on_listener(listener, ServerState::new(vault)).await?;
    Ok(())
}
