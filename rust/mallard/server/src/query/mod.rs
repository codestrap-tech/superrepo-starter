mod cache;
mod context;
mod describe;
mod lake;
mod limits;
mod result;
pub mod statement;
mod volatile;

pub use cache::{CacheKey, Cached, ResultCache};
pub(crate) use lake::to_duckdb;
pub use lake::{Lake, Output, ReadError, ReadResult, ReadShape, Rows};
pub use limits::{Limits, ReadLimits};

use std::sync::Arc;

use anyhow::Context;
use tokio::sync::watch;

use crate::{api, config::Config, store};

#[derive(Clone)]
pub struct App {
    pub db: sqlx::PgPool,
    pub config: Arc<Config>,
    pub lake: Lake,
    pub cache: ResultCache,
    pub catalog: context::CatalogCache,
    pub limits: Limits,
    pub history: store::History,
    pub journeys: store::Journeys,
    pub events: api::JourneyEvents,
    pub tokens: Option<Arc<api::AccessTokens>>,
    pub stopping: Stopping,
    pub started_at: time::OffsetDateTime,
}

pub async fn serve(config: Config) -> anyhow::Result<()> {
    let lake = Lake::open_read_only(&config)?;
    let db = store::connect(&config.database_url).await?;
    store::check_migrations(&db).await?;
    anyhow::ensure!(
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM transform_versions WHERE definition #>> '{spec,source,bucket}' IS NOT NULL AND definition #>> '{spec,source,connection}' IS NULL)")
            .fetch_one(&db).await?,
        "Start the loader to bind existing transform sources before serving queries"
    );
    let journeys = store::Journeys::new(db.clone());
    let ended = journeys
        .end_interrupted_steps()
        .await
        .context("Cannot close the journey steps a previous run left unfinished")?;
    if ended > 0 {
        tracing::warn!(
            steps = ended,
            "Marked journey steps from a previous run as failed"
        );
    }
    let app = App {
        db: db.clone(),
        catalog: context::CatalogCache::start(lake.clone()),
        lake,
        cache: ResultCache::new(config.cache_bytes),
        limits: Limits::new(config.read_limits),
        history: store::History::new(db.clone()),
        journeys,
        events: api::JourneyEvents::default(),
        tokens: match config.cloudflare_addr {
            Some(_) => Some(Arc::new(api::AccessTokens::new(
                config.token_issuers.clone(),
                config.jwks_refetch_after,
            )?)),
            None => None,
        },
        stopping: Stopping::on_signal(),
        started_at: time::OffsetDateTime::now_utc(),
        config: Arc::new(config),
    };
    let tailnet = listen(app.clone(), app.config.http_addr, api::FrontDoor::Tailnet).await?;
    let cloudflare = match app.config.cloudflare_addr {
        Some(addr) => Some(listen(app.clone(), addr, api::FrontDoor::Cloudflare).await?),
        None => None,
    };
    tracing::info!(
        http = %app.config.http_addr,
        cloudflare = ?app.config.cloudflare_addr,
        "serving"
    );
    tokio::try_join!(tailnet, async {
        match cloudflare {
            Some(server) => server.await,
            None => Ok(()),
        }
    })?;
    Ok(())
}

async fn listen(
    app: App,
    addr: std::net::SocketAddr,
    door: api::FrontDoor,
) -> anyhow::Result<impl std::future::Future<Output = anyhow::Result<()>>> {
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| {
            let setting = match door {
                api::FrontDoor::Tailnet => "MALLARD_HTTP_ADDR",
                api::FrontDoor::Cloudflare => "MALLARD_CLOUDFLARE_ADDR",
            };
            format!("Cannot bind {setting} at {addr}. Check that the address is available and the port is free")
        })?;
    Ok(async move {
        let stopping = app.stopping.clone();
        axum::serve(listener, api::router(app, door))
            .with_graceful_shutdown(stopping.wait())
            .await
            .with_context(|| format!("HTTP listener at {addr} stopped serving requests. Check the socket error before \
                restarting the query process"))
    })
}

#[derive(Clone)]
pub struct Stopping(watch::Receiver<bool>);

impl Stopping {
    fn on_signal() -> Self {
        let (tx, rx) = watch::channel(false);
        tokio::spawn(async move {
            shutdown().await;
            let _ = tx.send(true);
        });
        Self(rx)
    }

    pub async fn wait(mut self) {
        let _ = self.0.wait_for(|stopping| *stopping).await;
    }
}

pub(crate) async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("install the SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}
