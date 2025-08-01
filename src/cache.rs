use anyhow::Result;
use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::Response,
};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::fs;
use tracing::{debug, error, info};

// A serializable representation of http::HeaderMap.
#[derive(Serialize, Deserialize, Debug)]
struct SerializableHeaderMap(Vec<(String, String)>);

impl From<&HeaderMap> for SerializableHeaderMap {
    fn from(headers: &HeaderMap) -> Self {
        let vec = headers
            .iter()
            .filter_map(|(k, v)| v.to_str().ok().map(|v_str| (k.to_string(), v_str.to_string())))
            .collect();
        SerializableHeaderMap(vec)
    }
}

impl TryFrom<SerializableHeaderMap> for HeaderMap {
    type Error = anyhow::Error;

    fn try_from(serializable: SerializableHeaderMap) -> Result<Self, Self::Error> {
        let mut headers = HeaderMap::new();
        for (k, v) in serializable.0 {
            let key = HeaderName::from_bytes(k.as_bytes())?;
            let value = HeaderValue::from_str(&v)?;
            headers.insert(key, value);
        }
        Ok(headers)
    }
}

/// Metadata for a cached file.
#[derive(Serialize, Deserialize, Debug)]
pub struct CacheMetadata {
    pub expires_at: DateTime<Utc>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    headers: SerializableHeaderMap,
}

/// Represents a valid cache entry.
pub struct CacheHit {
    pub path: PathBuf,
    pub metadata: CacheMetadata,
}

/// Checks the cache for a valid entry.
pub async fn get_cache_hit(cache_dir: &Path, path: &str) -> Option<CacheHit> {
    let file_path = get_cache_path(cache_dir, path);
    let meta_path = get_meta_path(&file_path);

    if !file_path.exists() || !meta_path.exists() {
        return None;
    }

    let meta_content = match fs::read_to_string(&meta_path).await {
        Ok(content) => content,
        Err(e) => {
            error!("Failed to read metadata file {}: {}", meta_path.display(), e);
            return None;
        }
    };

    let metadata: CacheMetadata = match serde_json::from_str(&meta_content) {
        Ok(meta) => meta,
        Err(e) => {
            error!("Failed to deserialize metadata from {}: {}", meta_path.display(), e);
            // If metadata is corrupt, we should probably delete it and the file
            let _ = fs::remove_file(&file_path).await;
            let _ = fs::remove_file(&meta_path).await;
            return None;
        }
    };

    if Utc::now() > metadata.expires_at {
        debug!("Cache expired for path: {}", path);
        return None;
    }

    info!("Cache hit for path: {}", path);
    Some(CacheHit {
        path: file_path,
        metadata,
    })
}

/// Serves a file from the cache.
pub async fn serve_from_cache(hit: CacheHit) -> Result<Response> {
    let file_content = fs::read(hit.path).await?;
    let headers: HeaderMap = hit.metadata.headers.try_into()?;
    
    let mut response = Response::builder()
        .status(StatusCode::OK)
        .body(Body::from(file_content))?;
    
    *response.headers_mut() = headers;
    Ok(response)
}

/// Stores a response in the cache.
pub async fn store_in_cache(
    cache_dir: &Path,
    path: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<()> {
    let file_path = get_cache_path(cache_dir, path);
    let meta_path = get_meta_path(&file_path);

    // Ensure the directory for the file exists.
    if let Some(parent) = file_path.parent() {
        fs::create_dir_all(parent).await?;
    }

    // Write the file content.
    fs::write(&file_path, body).await?;
    info!("Stored response body at {}", file_path.display());

    // Create and write metadata.
    let metadata = CacheMetadata {
        expires_at: calculate_expiration(headers),
        etag: get_header_value(headers, "etag"),
        last_modified: get_header_value(headers, "last-modified"),
        headers: headers.into(),
    };

    let meta_json = serde_json::to_string_pretty(&metadata)?;
    fs::write(&meta_path, meta_json).await?;
    info!("Stored metadata at {}", meta_path.display());

    Ok(())
}

/// Calculates the expiration time based on response headers.
fn calculate_expiration(headers: &HeaderMap) -> DateTime<Utc> {
    let max_age = Duration::try_days(1).unwrap(); // 24-hour max
    let default_ttl = Duration::try_minutes(5).unwrap(); // 5-minute default

    if let Some(cache_control) = headers.get("cache-control").and_then(|v| v.to_str().ok()) {
        if let Some(max_age_str) = cache_control
            .split(',')
            .find_map(|part| part.trim().strip_prefix("max-age="))
        {
            if let Ok(seconds) = max_age_str.parse::<i64>() {
                let ttl = Duration::try_seconds(seconds).unwrap_or_default();
                // Enforce the 24-hour max
                return Utc::now() + std::cmp::min(ttl, max_age);
            }
        }
    }

    if let Some(expires_str) = get_header_value(headers, "expires") {
        if let Ok(expires_dt) = DateTime::parse_from_rfc2822(&expires_str) {
            let ttl = expires_dt.signed_duration_since(Utc::now());
            return Utc::now() + std::cmp::min(ttl, max_age);
        }
    }

    // Default expiration if no headers are found
    Utc::now() + default_ttl
}

fn get_header_value(headers: &HeaderMap, key: &str) -> Option<String> {
    headers
        .get(key)
        .and_then(|v| v.to_str().ok())
        .map(String::from)
}

/// Constructs the full path for a cached file from a request path.
pub fn get_cache_path(cache_dir: &Path, request_path: &str) -> PathBuf {
    let trimmed_path = request_path.strip_prefix('/').unwrap_or(request_path);
    cache_dir.join(trimmed_path)
}

/// Constructs the path for a metadata file from a cached file path.
fn get_meta_path(file_path: &Path) -> PathBuf {
    let extension = file_path.extension().and_then(|s| s.to_str()).unwrap_or("");
    let new_extension = if extension.is_empty() {
        "meta".to_string()
    } else {
        format!("{}.meta", extension)
    };
    file_path.with_extension(new_extension)
}
