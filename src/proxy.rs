use crate::{cache, AppState};
use axum::{
    body::Body,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tracing::{error, info, warn};

/// The core proxy handler with caching logic.
pub async fn proxy_handler(
    State(state): State<AppState>,
    Path(path): Path<String>,
) -> impl IntoResponse {
    // 1. Check cache first
    if let Some(hit) = cache::get_cache_hit(&state.cache_dir, &path).await {
        if let Ok(response) = cache::serve_from_cache(hit).await {
            return response;
        }
    }

    // 2. If cache miss, fetch from upstream
    info!("Cache miss. Proxying path: {} -> upstream", path);
    let upstream_url = format!("{}/{}", state.upstream_base_url, path);

    match fetch_and_cache(&state, &path, &upstream_url).await {
        Ok(response) => response,
        Err(e) => {
            error!("Failed to fetch from upstream: {}", e);
            (
                StatusCode::BAD_GATEWAY,
                format!("Error fetching from upstream: {}", e),
            )
                .into_response()
        }
    }
}

/// Fetches a resource from the upstream, stores it in the cache, and returns a response.
async fn fetch_and_cache(
    state: &AppState,
    path: &str,
    url: &str,
) -> anyhow::Result<Response> {
    let upstream_res = state.http_client.get(url).send().await?;

    let status = upstream_res.status();
    if !status.is_success() {
        warn!(
            "Upstream request to {} returned status {}",
            url,
            status
        );
        // Convert error response without caching
        return Ok(convert_response(upstream_res).await?);
    }

    let headers = upstream_res.headers().clone();
    let body_bytes = upstream_res.bytes().await?;

    // Store the response in the cache in the background.
    let cache_dir = state.cache_dir.clone();
    let path_owned = path.to_string();
    let headers_clone_for_cache = headers.clone();
    let body_bytes_clone_for_cache = body_bytes.clone();
    tokio::spawn(async move {
        if let Err(e) = cache::store_in_cache(&cache_dir, &path_owned, &headers_clone_for_cache, &body_bytes_clone_for_cache).await {
            error!("Failed to store response in cache: {}", e);
        }
    });

    // Build the response to the client
    let mut response_builder = Response::builder().status(status);
    *response_builder.headers_mut().unwrap() = headers;

    let body = Body::from(body_bytes);
    Ok(response_builder.body(body)?)
}

/// Converts a reqwest::Response into an axum::Response without caching.
async fn convert_response(res: reqwest::Response) -> anyhow::Result<Response> {
    let mut response_builder = Response::builder().status(res.status());
    *response_builder.headers_mut().unwrap() = res.headers().clone();
    let body = Body::from_stream(res.bytes_stream());
    Ok(response_builder.body(body)?)
}