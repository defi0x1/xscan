pub mod analysis;
pub mod api;
pub mod boost;
pub mod chain;
pub mod config;
pub mod db;
pub mod enrich;
pub mod ingest;
pub mod types;

use std::sync::Arc;
use tokio::sync::watch;

/// Shared handles. Cheap to clone.
#[derive(Clone)]
pub struct Ctx {
    pub cfg: Arc<config::Config>,
    pub db: db::Db,
    pub rpc: chain::rpc::Rpc,
    /// Latest OKB price in USD. 0.0 until the first successful read.
    pub okb_usd: watch::Receiver<f64>,
}
