//! Read-only GraphQL service (its own binary, `indexer-graphql`). It reads the same Postgres data as the
//! indexer's JSON-RPC, through the same `idx_*` code, with the read-only login. It never talks to Geth.
//!
//! One GraphQL request = one database snapshot: the first field that needs data checks out a pooled
//! connection with a REPEATABLE READ READ ONLY transaction open, every field runs on it, and it is
//! released when the request ends.

pub mod follow;
mod schema;

use std::sync::{Arc, Mutex};

use async_graphql::{EmptyMutation, EmptySubscription, Schema};
use async_graphql_axum::{GraphQLRequest, GraphQLResponse};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::api::methods;
use crate::api::params::ApiErr;
use crate::db::{ChainDb, Conn};
use crate::state::Shared;

pub use schema::Query;

pub type IndexerSchema = Schema<Query, EmptyMutation, EmptySubscription>;

/// Limits for one query. Depth stops runaway nesting (25 leaves room for GraphiQL's schema
/// request, which nests `ofType` about 13 deep); complexity counts every field, with list fields
/// multiplied by how many items they ask for, and is what actually bounds a query's cost.
pub const MAX_DEPTH: usize = 25;
pub const MAX_COMPLEXITY: usize = 20_000;

pub fn schema() -> IndexerSchema {
    Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_depth(MAX_DEPTH)
        .limit_complexity(MAX_COMPLEXITY)
        .finish()
}

/// The request's snapshot, shared by all its resolvers.
pub struct Snapshot {
    sh: Arc<Shared>,
    db: Option<Arc<ChainDb>>,
    conn: Mutex<Option<Conn>>,
}

impl Snapshot {
    pub fn new(sh: Arc<Shared>) -> Arc<Self> {
        let db = sh.db();
        Arc::new(Snapshot { sh, db, conn: Mutex::new(None) })
    }

    /// Run one `idx_*` method on this request's snapshot. A savepoint keeps one failing field from
    /// aborting the transaction the other fields share.
    pub async fn call(self: &Arc<Self>, method: &'static str, params: Value) -> Result<Value, ApiErr> {
        let me = self.clone();
        tokio::task::spawn_blocking(move || {
            let db = me.db.clone().ok_or(ApiErr::NotReady)?;
            let mut g = me.conn.lock().map_err(|_| ApiErr::Internal("snapshot lock poisoned".into()))?;
            if g.is_none() {
                *g = Some(db.snapshot()?);
            }
            let c = g.as_mut().expect("just set");
            c.batch("SAVEPOINT f")?;
            let out = methods::run(c, &me.sh, db.chain_id, method, params);
            c.batch(if out.is_ok() { "RELEASE SAVEPOINT f" } else { "ROLLBACK TO SAVEPOINT f" })?;
            out
        })
        .await
        .map_err(|e| ApiErr::Internal(e.to_string()))?
    }

    /// End the snapshot and return its connection to the pool.
    pub async fn finish(self: Arc<Self>) {
        let conn = self.conn.lock().ok().and_then(|mut g| g.take());
        if let (Some(conn), Some(db)) = (conn, self.db.clone()) {
            let _ = tokio::task::spawn_blocking(move || db.release(conn)).await;
        }
    }
}

#[derive(Clone)]
pub struct App {
    pub sh: Arc<Shared>,
    pub schema: IndexerSchema,
    pub graphiql: bool,
}

/// `POST /` runs a query; `GET /` serves GraphiQL (if enabled); `GET /health` reports sync state.
/// Served under `/apps/graphql/` with the prefix stripped, so every link is relative.
pub fn router(sh: Arc<Shared>, graphiql: bool) -> Router {
    Router::new()
        .route("/", get(page).post(run))
        .route("/health", get(health))
        .with_state(App { sh, schema: schema(), graphiql })
}

pub async fn execute(app: &App, req: async_graphql::Request) -> async_graphql::Response {
    let snap = Snapshot::new(app.sh.clone());
    let resp = app.schema.execute(req.data(snap.clone())).await;
    snap.finish().await;
    resp
}

async fn run(State(app): State<App>, req: GraphQLRequest) -> GraphQLResponse {
    execute(&app, req.into_inner()).await.into()
}

async fn page(State(app): State<App>, headers: HeaderMap) -> impl IntoResponse {
    if !app.graphiql {
        return (StatusCode::NOT_FOUND, Html("GraphiQL is turned off; POST GraphQL queries to this URL.".to_string()));
    }
    let endpoint = endpoint(headers.get("x-forwarded-prefix").and_then(|v| v.to_str().ok()));
    (StatusCode::OK, Html(async_graphql::http::GraphiQLSource::build().endpoint(&endpoint).title("Ephemery indexer GraphQL").finish()))
}

/// The path GraphiQL should POST to. GraphiQL resolves its endpoint against the site's origin, not the
/// page's path, so behind the gateway (which serves us at /apps/graphql/ and strips the prefix) it
/// needs the full path; the gateway passes the prefix in `X-Forwarded-Prefix`. Anything that isn't a
/// plain same-site path is ignored (the value ends up inside the page's script, and `//host` would
/// point GraphiQL at another site).
pub fn endpoint(prefix: Option<&str>) -> String {
    let ok = |p: &str| {
        p.starts_with('/') && !p.starts_with("//") && p.len() <= 128 && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b))
    };
    match prefix.map(str::trim).filter(|p| ok(p)) {
        Some(p) => format!("{}/", p.trim_end_matches('/')),
        None => "/".to_string(),
    }
}

async fn health(State(app): State<App>) -> (StatusCode, Json<Value>) {
    match app.sh.db() {
        Some(db) => (StatusCode::OK, Json(json!({"chain_id": db.chain_id, "node_head": app.sh.heads().head}))),
        None => (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "no chain found in the database yet"}))),
    }
}

#[cfg(test)]
mod tests {
    use super::endpoint;

    #[test]
    fn graphiql_endpoint_follows_the_gateway_prefix() {
        assert_eq!(endpoint(Some("/apps/graphql")), "/apps/graphql/");
        assert_eq!(endpoint(Some("/apps/graphql/")), "/apps/graphql/");
        assert_eq!(endpoint(None), "/");
        assert_eq!(endpoint(Some("x')</script>")), "/");
        assert_eq!(endpoint(Some("//evil.example")), "/"); // would be another site, not a path
    }
}
