use indexer::config::Config;
use indexer::ingest::Indexer;
use indexer::rpc::Rpc;
use indexer::state::Shared;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();
    let cfg = Config::from_env();
    info!(?cfg, "starting indexer v2");

    let sh = Shared::new(cfg.clone());
    let geth = Rpc::new(cfg.rpc_url.clone());
    tokio::spawn(Indexer::new(sh.clone(), geth.clone()).run());

    let listener = tokio::net::TcpListener::bind(&cfg.listen_addr).await?;
    info!("listening on {}", cfg.listen_addr);
    axum::serve(listener, indexer::api::router(sh, geth)).await?;
    Ok(())
}
