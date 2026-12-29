use anyhow::Result;
use std::sync::Arc;
use tokio::sync::{broadcast, watch};
use xscan::{
    Ctx,
    analysis::{filter, market, tracker},
    api,
    chain::rpc::Rpc,
    config::Config,
    db::Db,
    enrich::{profile, risk},
    ingest::{collector, import},
};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let cfg = Config::from_env()?;
    let rpc = Rpc::new(cfg.rpc_urls.clone());
    let db = Db::connect(&cfg.database_url).await?;
    let (okb_tx, okb_usd) = watch::channel(market::read_okb_price(&rpc).await?);
    let ctx = Ctx { cfg: Arc::new(cfg), db, rpc: rpc.clone(), okb_usd };
    let imports = Arc::new(import::Imports::default());
    let (ticks, _) = broadcast::channel(1024);
    tracing::info!(listen = ctx.cfg.listen, okb_usd = *ctx.okb_usd.borrow(), "starting");

    // Any task ending is fatal: exit and let the supervisor restart from the cursor.
    tokio::select! {
        r = market::run_okb_price(rpc, okb_tx) => r,
        r = filter::run(ctx.clone(), ticks.subscribe()) => r,
        r = tracker::run(ctx.clone(), ticks.subscribe()) => r,
        r = risk::run(ctx.clone()) => r,
        r = profile::run(ctx.clone()) => r,
        r = import::run(ctx.clone(), imports.clone()) => r,
        r = api::run(ctx.clone(), ticks.clone(), imports) => r,
        r = collector::run(ctx.clone(), ticks.clone()) => r,
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}
