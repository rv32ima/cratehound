mod bandcamp;
mod config;
mod db;
mod lidarr;
mod matcher;
mod metrics;
mod notify;
mod rate_limit;
mod slskd;
mod tagger;
mod tidal;
mod transcode;
mod web;
mod workers;

use anyhow::Result;
use clap::Parser;
use config::Config;
use db::Database;
use lidarr::LidarrClient;
use rate_limit::SearchRateLimiter;
use slskd::SlskdClient;
use std::path::PathBuf;
use std::sync::Arc;
use tidal::TidalClient;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tracing::info;
use tracing_subscriber::EnvFilter;
use workers::AppState;

#[derive(Parser, Debug)]
#[command(name = "cratehound", version, about = "Rate-limit-safe Lidarr <-> slskd + tiddl bridge")]
struct Cli {
    /// Path to TOML configuration file
    #[arg(short, long, env = "CRATEHOUND_CONFIG", default_value = "config.toml")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("cratehound=info,tower_http=warn")),
        )
        .init();

    let cli = Cli::parse();
    let cfg = Arc::new(Config::load(&cli.config)?);

    let db = Database::open(&cfg.database.path)?;
    let recovered = db.recover_stuck_searching()?;
    if recovered > 0 {
        info!(recovered, "recovered albums stuck in searching state");
    }
    let recovered_dls = db.recover_orphaned_downloads()?;
    if recovered_dls > 0 {
        info!(
            recovered_dls,
            "recovered orphaned in-process downloads from prior restart"
        );
    }

    let lidarr = LidarrClient::new(cfg.lidarr.url.clone(), cfg.lidarr_api_key()?)?;
    let slskd = if cfg.slskd.enabled {
        Some(SlskdClient::new(
            cfg.slskd.url.clone(),
            cfg.slskd_api_key()?,
        )?)
    } else {
        None
    };
    let tidal = TidalClient::new(cfg.tidal.clone())?;
    let bandcamp = bandcamp::BandcampClient::new(cfg.bandcamp.clone())?;
    let limiter = SearchRateLimiter::new(cfg.rate_limit.clone(), cfg.tidal.clone(), db.clone());
    let notifier = notify::DiscordNotifier::new(&cfg.notifications, cfg.discord_webhook_url()?);
    let metrics = Arc::new(metrics::Metrics::new());

    let state = AppState {
        cfg: cfg.clone(),
        db: db.clone(),
        lidarr,
        slskd,
        tidal,
        bandcamp,
        limiter,
        notifier,
        metrics,
        sync_notify: Arc::new(Notify::new()),
        bandcamp_sync_notify: Arc::new(Notify::new()),
    };

    db.log_event("info", None, "cratehound started");

    tokio::spawn(workers::lidarr_sync_loop(state.clone()));
    tokio::spawn(workers::bandcamp_sync_loop(state.clone()));
    tokio::spawn(workers::search_worker_loop(state.clone()));
    tokio::spawn(workers::download_monitor_loop(state.clone()));
    tokio::spawn(workers::import_monitor_loop(state.clone()));

    let app = web::router(state);
    let listener = TcpListener::bind(&cfg.server.listen).await?;
    info!(listen = %cfg.server.listen, "cratehound web ui listening");
    axum::serve(listener, app).await?;

    Ok(())
}
