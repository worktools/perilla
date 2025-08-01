use axum::{routing::get, Router};
use reqwest::Client;
use std::net::SocketAddr;
use std::path::PathBuf;
use tokio::fs;
use tracing::info;
use tracing_subscriber::fmt::writer::MakeWriterExt;

mod cache;
mod proxy;

const CACHE_DIR: &str = "cache";
const LOG_FILE: &str = "perilla.log";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // --- Logging Setup ---
    // Create a non-blocking file appender.
    let file_appender = tracing_appender::rolling::never(".", LOG_FILE);
    let (non_blocking_appender, _guard) = tracing_appender::non_blocking(file_appender);

    // Combine file logging with stdout logging.
    let writer = non_blocking_appender.and(std::io::stdout);

    tracing_subscriber::fmt()
        .with_writer(writer)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    // --- Application Setup ---
    info!("Starting perilla server...");

    // Ensure the cache directory exists.
    info!("Ensuring cache directory exists at '{}'", CACHE_DIR);
    fs::create_dir_all(CACHE_DIR).await?;
    let cache_dir = PathBuf::from(CACHE_DIR);

    // Define the upstream server.
    let upstream_base_url = "https://oss-fx.nioint.com".to_string();

    // Create a shared reqwest client.
    let http_client = Client::builder().build()?;

    // Create the application state.
    let app_state = AppState {
        upstream_base_url,
        http_client,
        cache_dir,
    };

    // Create the Axum router.
    let app = Router::new()
        .route("/*path", get(proxy::proxy_handler))
        .with_state(app_state);

    // Bind the address and start the service.
    let addr = SocketAddr::from(([0, 0, 0, 0], 3000));
    info!("Perilla proxy server listening on {}", addr);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}

#[derive(Clone)]
pub struct AppState {
    pub upstream_base_url: String,
    pub http_client: Client,
    pub cache_dir: PathBuf,
}
