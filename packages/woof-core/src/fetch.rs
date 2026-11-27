use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use futures::StreamExt;
use reqwest::Client;
use sha2::{Digest, Sha256};

use crate::error::{Result, WoofError};
use crate::hash::{normalize_sha256, parse_sha256sums, sha256_file};
use crate::store::Store;

/// Default maximum number of concurrent HTTP downloads.
pub const DEFAULT_MAX_CONCURRENCY: usize = 8;

/// Request to fetch and verify a single remote blob.
#[derive(Debug, Clone)]
pub struct BlobFetchRequest {
    pub filename: String,
    pub url: String,
    pub expected_sha256: Option<String>,
}

/// Verified blob result stored in the global CAS.
#[derive(Debug, Clone)]
pub struct FetchedBlob {
    pub filename: String,
    pub url: String,
    pub sha256: String,
    pub path: PathBuf,
    pub from_cache: bool,
}

/// Async streaming HTTP/file fetcher backed by the global CAS [`Store`].
#[derive(Debug, Clone)]
pub struct Fetcher {
    client: Client,
    store: Store,
    offline: bool,
}

impl Fetcher {
    /// Construct a new fetcher using pure-Rust TLS (`rustls`).
    pub fn new(store: Store, offline: bool) -> Result<Self> {
        let client = Client::builder()
            .user_agent(concat!("woof/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| WoofError::Http { url: "<client>".to_string(), message: e.to_string() })?;
        Ok(Self { client, store, offline })
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn is_offline(&self) -> bool {
        self.offline
    }

    /// Fetch a single blob with streaming SHA-256 verification and atomic CAS commit.
    pub async fn fetch_blob(
        &self,
        url: &str,
        expected_sha256: Option<&str>,
    ) -> Result<(String, PathBuf, bool)> {
        let expected = expected_sha256.map(normalize_sha256).transpose()?;

        // 1. Fast path: verified hit in the global CAS store (works online & offline).
        if let Some(expected_hash) = &expected
            && let Some(cached) = self.store.get_verified_blob(expected_hash)?
        {
            return Ok((expected_hash.clone(), cached, true));
        }

        // 2. Local `file://` URL support (works even offline for local mirrors).
        if let Some(local_path) = parse_file_url(url) {
            let actual = sha256_file(&local_path)?;
            if let Some(expected_hash) = &expected
                && actual != *expected_hash
            {
                return Err(WoofError::HashMismatch {
                    resource: url.to_string(),
                    expected: expected_hash.clone(),
                    actual,
                });
            }
            let bytes = std::fs::read(&local_path).map_err(|e| WoofError::io(&local_path, e))?;
            let (digest, path) = self.store.put_blob_bytes(url, &bytes, expected.as_deref())?;
            return Ok((digest, path, false));
        }

        // 3. Transport security guard: reject plaintext `http://` to non-loopback hosts.
        if url.starts_with("http://") && !crate::manifest::is_loopback_http(url) {
            return Err(WoofError::Http {
                url: url.to_string(),
                message: "refused insecure plaintext `http://` download (use `https://`)"
                    .to_string(),
            });
        }

        // 4. Offline guard: never touch the network.
        if url.starts_with("http://") && !crate::manifest::is_loopback_http(url) {
            return Err(WoofError::Http {
                url: url.to_string(),
                message: "refused insecure plaintext `http://` checksums fetch (use `https://`)"
                    .to_string(),
            });
        }

        if self.offline {
            return Err(WoofError::OfflineCacheMiss { resource: url.to_string() });
        }

        // 4. Streaming HTTP download directly to CAS temp file with live SHA-256 hashing.
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| WoofError::Http { url: url.to_string(), message: e.to_string() })?;

        if !response.status().is_success() {
            return Err(WoofError::Http {
                url: url.to_string(),
                message: format!("HTTP status {}", response.status()),
            });
        }

        let mut temp = self.store.create_temp_file()?;
        let mut hasher = Sha256::new();
        let mut stream = response.bytes_stream();

        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res
                .map_err(|e| WoofError::Http { url: url.to_string(), message: e.to_string() })?;
            hasher.update(&chunk);
            temp.write_all(&chunk).map_err(|e| WoofError::io(temp.path(), e))?;
        }
        temp.flush().map_err(|e| WoofError::io(temp.path(), e))?;

        let actual = hex::encode(hasher.finalize());
        if let Some(expected_hash) = &expected
            && actual != *expected_hash
        {
            // Dropping `temp` removes the unverified file automatically (fail-closed).
            drop(temp);
            return Err(WoofError::HashMismatch {
                resource: url.to_string(),
                expected: expected_hash.clone(),
                actual,
            });
        }

        let dest = self.store.commit_blob_from_temp(temp, &actual)?;
        Ok((actual, dest, false))
    }

    /// Fetch multiple blobs concurrently with bounded parallelism.
    pub async fn fetch_blobs_parallel(
        &self,
        requests: Vec<BlobFetchRequest>,
        max_concurrency: usize,
    ) -> Result<Vec<FetchedBlob>> {
        let concurrency = max_concurrency.max(1);
        let this = Arc::new(self.clone());

        let mut results: Vec<FetchedBlob> =
            futures::stream::iter(requests.into_iter().map(|req| {
                let fetcher = Arc::clone(&this);
                async move {
                    let (sha256, path, from_cache) =
                        fetcher.fetch_blob(&req.url, req.expected_sha256.as_deref()).await?;
                    Ok::<FetchedBlob, WoofError>(FetchedBlob {
                        filename: req.filename,
                        url: req.url,
                        sha256,
                        path,
                        from_cache,
                    })
                }
            }))
            .buffer_unordered(concurrency)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>>>()?;

        results.sort_by(|a, b| a.filename.cmp(&b.filename));
        Ok(results)
    }

    /// Fetch and parse a remote `SHA256SUMS` file.
    pub async fn fetch_sha256sums(&self, url: &str) -> Result<BTreeMap<String, String>> {
        if let Some(local_path) = parse_file_url(url) {
            let text =
                std::fs::read_to_string(&local_path).map_err(|e| WoofError::io(&local_path, e))?;
            return Ok(parse_sha256sums(&text));
        }

        if url.starts_with("http://") && !crate::manifest::is_loopback_http(url) {
            return Err(WoofError::Http {
                url: url.to_string(),
                message: "refused insecure plaintext `http://` checksums fetch (use `https://`)"
                    .to_string(),
            });
        }

        if self.offline {
            return Err(WoofError::OfflineCacheMiss { resource: url.to_string() });
        }

        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| WoofError::Http { url: url.to_string(), message: e.to_string() })?;

        if !response.status().is_success() {
            return Err(WoofError::Http {
                url: url.to_string(),
                message: format!("HTTP status {}", response.status()),
            });
        }

        let text = response
            .text()
            .await
            .map_err(|e| WoofError::Http { url: url.to_string(), message: e.to_string() })?;
        Ok(parse_sha256sums(&text))
    }
}

fn parse_file_url(url: &str) -> Option<PathBuf> {
    let stripped = url.strip_prefix("file://")?;
    #[cfg(windows)]
    {
        // Handle `file:///C:/path` as well as `file://C:/path`.
        let trimmed = stripped.strip_prefix('/').unwrap_or(stripped);
        Some(PathBuf::from(trimmed.replace('/', "\\")))
    }
    #[cfg(not(windows))]
    {
        Some(PathBuf::from(stripped))
    }
}
