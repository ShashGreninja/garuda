//! `indexer-graphql`: the read-only GraphQL service. Reads Postgres with the read-only login; never
//! talks to Geth.

use std::time::Duration;

use indexer::config::{redact_url, Config};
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
    let graphiql = !matches!(std::env::var("GRAPHIQL").as_deref(), Ok("0" | "false" | "off"));
    let url = cfg.database_read_url.clone();
    let listen = cfg.listen_addr.clone();
    info!(db = %redact_url(&url), graphiql, "starting indexer-graphql");

    let sh = Shared::new(Config { cache_max_bytes: 0, ..cfg });
    tokio::spawn(indexer::graphql::follow::follow(sh.clone(), url, Duration::from_secs(1)));

    let listener = tokio::net::TcpListener::bind(&listen).await?;
    info!("listening on {listen}");
    axum::serve(listener, indexer::graphql::router(sh, graphiql)).await?;
    Ok(())
}
