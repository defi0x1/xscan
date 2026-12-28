pub mod boost;
pub mod collector;
pub mod config;
pub mod constants;
pub mod db;
pub mod enrich;
pub mod events;
pub mod filter;
pub mod import;
pub mod market;
pub mod profile;
pub mod rpc;
pub mod tracker;
pub mod types;
pub mod web;

use std::sync::Arc;
use tokio::sync::watch;

/// Shared handles. Cheap to clone.
#[derive(Clone)]
pub struct Ctx {
    pub cfg: Arc<config::Config>,
    pub db: db::Db,
    pub rpc: rpc::Rpc,
    /// Latest OKB price in USD. 0.0 until the first successful read.
    pub okb_usd: watch::Receiver<f64>,
}
