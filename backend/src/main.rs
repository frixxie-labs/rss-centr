use std::time::Duration;

use clap::Parser;
use metrics_exporter_prometheus::PrometheusBuilder;
use reqwest::Client;
use rss_centr_core::error_chain::ErrorChain;
use sqlx::PgPool;
use thiserror::Error;
use tokio::{net::TcpListener, sync::broadcast};
use tracing::{Level, error, info};
use tracing_subscriber::FmtSubscriber;

use crate::{
    config::BackendConfig,
    events::{NewFeedItemEvent, NewFeedItemListener},
    handlers::create_router,
    search::SearchState,
    storage::StorageError,
    summary::SummaryState,
};

mod config;
pub mod events;
pub mod feed;
pub mod handlers;
pub mod search;
pub mod storage;
mod summary;

const SEARCH_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl std::str::FromStr for LogLevel {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "trace" => Ok(LogLevel::Trace),
            "debug" => Ok(LogLevel::Debug),
            "info" => Ok(LogLevel::Info),
            "warn" => Ok(LogLevel::Warn),
            "error" => Ok(LogLevel::Error),
            _ => Err("unknown log level".to_string()),
        }
    }
}

impl From<LogLevel> for Level {
    fn from(log_level: LogLevel) -> Self {
        match log_level {
            LogLevel::Trace => Level::TRACE,
            LogLevel::Debug => Level::DEBUG,
            LogLevel::Info => Level::INFO,
            LogLevel::Warn => Level::WARN,
            LogLevel::Error => Level::ERROR,
        }
    }
}

#[derive(Debug, Clone, Parser)]
pub struct Opts {
    #[arg(long, default_value = "0.0.0.0:8080")]
    host: String,

    #[arg(
        short,
        long,
        env = "DATABASE_URL",
        default_value = "postgres://postgres:postgres@localhost:5432/rss_centr"
    )]
    db_url: String,

    #[arg(short, long, default_value = "info")]
    log_level: LogLevel,
}

#[derive(Debug, Error)]
enum StartupError {
    #[error("failed to install tracing subscriber")]
    Tracing(#[from] tracing::subscriber::SetGlobalDefaultError),
    #[error("failed to build {client} HTTP client")]
    HttpClient {
        client: &'static str,
        source: reqwest::Error,
    },
    #[error("failed to install metrics recorder/exporter")]
    Metrics(#[from] metrics_exporter_prometheus::BuildError),
    #[error("failed to connect to {url}")]
    Connect { url: String, source: sqlx::Error },
    #[error("failed to run migrations")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("failed to start new feed item listener")]
    Listener(#[from] StorageError),
    #[error("failed to bind {host}")]
    Bind {
        host: String,
        source: std::io::Error,
    },
    #[error("server exited unexpectedly")]
    Serve(#[source] std::io::Error),
    #[error("new item listener stopped, shutting down")]
    ListenerStopped,
}

#[tokio::main]
async fn main() -> Result<(), StartupError> {
    let opts = Opts::parse();
    let config = BackendConfig::from_lookup(|name| std::env::var(name).ok());
    let level: Level = opts.log_level.into();
    let subscriber = FmtSubscriber::builder()
        .with_max_level(level)
        .json()
        .flatten_event(true)
        .finish();
    tracing::subscriber::set_global_default(subscriber)?;

    let search_http = Client::builder()
        .timeout(SEARCH_HTTP_TIMEOUT)
        .build()
        .map_err(|source| StartupError::HttpClient {
            client: "search",
            source,
        })?;
    // Summary requests set their own metadata/generation deadlines; do not apply
    // the search client's overall timeout to these longer-running calls.
    let summary_http = Client::builder()
        .build()
        .map_err(|source| StartupError::HttpClient {
            client: "summary",
            source,
        })?;

    let metrics_handler = PrometheusBuilder::new().install_recorder()?;

    let redacted_db_url = redact_db_url(&opts.db_url);
    info!("Connecting to DB at {redacted_db_url}");
    let pool = PgPool::connect(&opts.db_url)
        .await
        .map_err(|source| StartupError::Connect {
            url: redacted_db_url,
            source,
        })?;

    sqlx::migrate!().run(&pool).await?;

    let (new_item_tx, _new_item_rx) = broadcast::channel::<NewFeedItemEvent>(1 << 12);
    let new_item_listener = NewFeedItemListener::connect(&pool).await?;

    let new_item_listener_pool = pool.clone();
    let new_item_listener_tx = new_item_tx.clone();
    let new_item_listener_handle = tokio::spawn(async move {
        new_item_listener
            .run(new_item_listener_pool, new_item_listener_tx)
            .await
    });

    let embedding_model = config.search.model.clone();
    let search_state = SearchState::new(
        pool.clone(),
        search_http,
        config.ollama_url.clone(),
        config.search,
    );
    let summary_state = SummaryState::new(
        pool.clone(),
        summary_http,
        config.ollama_url,
        config.summary_models,
    )
    .with_embedding_model(embedding_model)
    .with_keep_alive(config.summary_keep_alive);
    let centroids = search_state.centroids.clone();
    let centroid_pool = pool.clone();
    tokio::spawn(async move { centroids.run_loader(&centroid_pool).await });

    let app = create_router(
        pool,
        search_state,
        summary_state,
        metrics_handler,
        new_item_tx,
    );

    let listener = TcpListener::bind(&opts.host)
        .await
        .map_err(|source| StartupError::Bind {
            host: opts.host.clone(),
            source,
        })?;
    tokio::select! {
        result = axum::serve(listener, app) => {
            result.map_err(StartupError::Serve)?;
        }
        result = new_item_listener_handle => {
            match result {
                Ok(Ok(())) => error!("new item listener exited unexpectedly"),
                Ok(Err(e)) => error!(error = %ErrorChain(&e), "new item listener failed"),
                Err(e) => error!("new item listener panicked: {e}"),
            }
            return Err(StartupError::ListenerStopped);
        }
    }
    Ok(())
}

/// Hide the password of a database URL so it can be logged.
fn redact_db_url(db_url: &str) -> String {
    match reqwest::Url::parse(db_url) {
        Ok(mut url) => {
            if url.password().is_some() && url.set_password(Some("***")).is_err() {
                return "<unparseable database url>".to_string();
            }
            url.to_string()
        }
        Err(_) => "<unparseable database url>".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::redact_db_url;

    #[test]
    fn redacts_password() {
        assert_eq!(
            redact_db_url("postgresql://postgres:admin@server:5432/rsscentr"),
            "postgresql://postgres:***@server:5432/rsscentr"
        );
    }

    #[test]
    fn keeps_url_without_password() {
        assert_eq!(
            redact_db_url("postgres://postgres@localhost:5432/rss_centr"),
            "postgres://postgres@localhost:5432/rss_centr"
        );
    }

    #[test]
    fn hides_unparseable_url() {
        assert_eq!(
            redact_db_url("not a url :secret"),
            "<unparseable database url>"
        );
    }
}
