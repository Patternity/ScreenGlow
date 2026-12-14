//! Release providers: the [`Provider`] abstraction and GitHub Releases.
//!
//! The GitHub provider reads the public REST API without a token: one request lists the
//! newest releases, sent with `If-None-Match` so an unchanged list costs a `304` that does
//! not count against the rate limit. Rate-limit responses (`403`/`429` with
//! `x-ratelimit-remaining: 0`, `x-ratelimit-reset` or `retry-after`) become
//! [`ProviderError::RateLimited`]. Downloads are accepted only from the official repository's
//! `releases/download/` URLs; GitHub's HTTPS redirect to its asset storage is followed, and
//! plain HTTP is refused. Every read is bounded in size and time.

use std::io::{Read, Write};
use std::time::Duration;

use serde::Deserialize;
use thiserror::Error;

use crate::release::{Asset, Release};
use crate::trust::Repository;

/// Largest accepted release list.
const MAX_LISTING_BYTES: u64 = 4 * 1024 * 1024;
/// Releases requested per check; the newest ones are enough to find an update.
const PER_PAGE: u32 = 30;

/// A release list response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    /// The list did not change since the given entity tag.
    NotModified,
    /// A new list.
    Fresh {
        /// The releases, newest first.
        releases: Vec<Release>,
        /// Entity tag for the next conditional request.
        etag: Option<String>,
    },
}

/// Why a provider request failed.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum ProviderError {
    /// No connection, DNS failure, timeout or TLS failure.
    #[error("network unavailable: {0}")]
    Network(String),
    /// The provider asks to wait.
    #[error("the release server asked to retry in {} s", .retry_after.as_secs())]
    RateLimited {
        /// How long to wait before the next request.
        retry_after: Duration,
    },
    /// An unexpected HTTP status.
    #[error("the release server answered HTTP {0}")]
    Status(u16),
    /// The response could not be understood.
    #[error("unexpected release data: {0}")]
    Invalid(String),
    /// The response exceeded the expected size.
    #[error("the download is larger than announced")]
    TooLarge,
    /// The URL does not belong to the official release provider.
    #[error("refusing to download from {0}")]
    Untrusted(String),
    /// The caller cancelled the transfer.
    #[error("the download was cancelled")]
    Cancelled,
    /// Writing the download failed.
    #[error("cannot store the download: {0}")]
    Storage(String),
}

/// A source of releases and their files.
pub trait Provider: Send + Sync {
    /// Lists releases; `etag` from an earlier [`Listing::Fresh`] makes the request conditional.
    fn releases(&self, etag: Option<&str>) -> Result<Listing, ProviderError>;

    /// Streams `asset` into `sink`, at most `limit` bytes. `progress` receives the bytes
    /// written so far and returns false to cancel. Returns the byte count.
    fn download(
        &self,
        asset: &Asset,
        limit: u64,
        sink: &mut dyn Write,
        progress: &mut dyn FnMut(u64) -> bool,
    ) -> Result<u64, ProviderError>;
}

/// Copies a bounded stream with progress and cancellation.
pub fn copy_bounded(
    reader: &mut dyn Read,
    limit: u64,
    sink: &mut dyn Write,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<u64, ProviderError> {
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        if read == 0 {
            return Ok(total);
        }
        total += read as u64;
        if total > limit {
            return Err(ProviderError::TooLarge);
        }
        sink.write_all(&buffer[..read])
            .map_err(|error| ProviderError::Storage(error.to_string()))?;
        if !progress(total) {
            return Err(ProviderError::Cancelled);
        }
    }
}

/// GitHub Releases of one repository.
#[derive(Debug)]
pub struct GitHub {
    api: ureq::Agent,
    files: ureq::Agent,
    listing_url: String,
    download_prefix: String,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    name: Option<String>,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

fn agent(user_agent: &str, https_only: bool, body: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(https_only)
        .http_status_as_error(false)
        .max_redirects(5)
        .user_agent(user_agent)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(body))
        .build()
        .into()
}

fn network(error: &ureq::Error) -> ProviderError {
    ProviderError::Network(error.to_string())
}

impl GitHub {
    /// The public releases of `repository`. `version` goes into the generic User-Agent
    /// GitHub requires; no account, token or personal data is sent.
    pub fn new(repository: &Repository, version: &str) -> Self {
        Self::with_base(
            "https://api.github.com",
            "https://github.com",
            repository,
            version,
            true,
        )
    }

    fn with_base(api: &str, web: &str, repository: &Repository, version: &str, https_only: bool) -> Self {
        let user_agent = format!("ScreenGlow/{version} (update check)");
        Self {
            api: agent(&user_agent, https_only, Duration::from_mins(1)),
            files: agent(&user_agent, https_only, Duration::from_mins(30)),
            listing_url: format!(
                "{api}/repos/{}/{}/releases?per_page={PER_PAGE}",
                repository.owner, repository.name
            ),
            download_prefix: format!(
                "{web}/{}/{}/releases/download/",
                repository.owner, repository.name
            ),
        }
    }

    /// A provider for a local test server (plain HTTP allowed).
    #[cfg(test)]
    pub(crate) fn for_test(base: &str, repository: &Repository) -> Self {
        Self::with_base(base, base, repository, "0.0.0-test", false)
    }

    fn rate_limit(response: &ureq::http::Response<ureq::Body>) -> Option<Duration> {
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<u64>().ok())
        };
        if let Some(seconds) = header("retry-after") {
            return Some(Duration::from_secs(seconds.max(1)));
        }
        if header("x-ratelimit-remaining") == Some(0) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs());
            let reset = header("x-ratelimit-reset").unwrap_or(now + 3600);
            return Some(Duration::from_secs(reset.saturating_sub(now).max(1)));
        }
        None
    }
}

impl Provider for GitHub {
    fn releases(&self, etag: Option<&str>) -> Result<Listing, ProviderError> {
        let mut request = self
            .api
            .get(&self.listing_url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(etag) = etag {
            request = request.header("If-None-Match", etag);
        }
        let mut response = request.call().map_err(|error| network(&error))?;
        match response.status().as_u16() {
            304 => Ok(Listing::NotModified),
            200 => {
                let etag = response
                    .headers()
                    .get("etag")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                let body = response
                    .body_mut()
                    .with_config()
                    .limit(MAX_LISTING_BYTES)
                    .read_to_vec()
                    .map_err(|error| network(&error))?;
                let releases: Vec<GitHubRelease> = serde_json::from_slice(&body)
                    .map_err(|error| ProviderError::Invalid(error.to_string()))?;
                Ok(Listing::Fresh {
                    releases: releases
                        .into_iter()
                        .map(|release| Release {
                            name: release.name.unwrap_or_else(|| release.tag_name.clone()),
                            tag: release.tag_name,
                            draft: release.draft,
                            prerelease: release.prerelease,
                            notes: release.body.unwrap_or_default(),
                            assets: release
                                .assets
                                .into_iter()
                                .map(|asset| Asset {
                                    name: asset.name,
                                    size: asset.size,
                                    url: asset.browser_download_url,
                                })
                                .collect(),
                        })
                        .collect(),
                    etag,
                })
            }
            403 | 429 => Err(Self::rate_limit(&response)
                .map_or(ProviderError::Status(response.status().as_u16()), |retry_after| {
                    ProviderError::RateLimited { retry_after }
                })),
            status => Err(ProviderError::Status(status)),
        }
    }

    fn download(
        &self,
        asset: &Asset,
        limit: u64,
        sink: &mut dyn Write,
        progress: &mut dyn FnMut(u64) -> bool,
    ) -> Result<u64, ProviderError> {
        let file = asset.url.strip_prefix(&self.download_prefix);
        if file.is_none_or(|rest| rest.contains("..") || rest.contains('?') || rest.contains('#')) {
            return Err(ProviderError::Untrusted(asset.url.clone()));
        }
        let mut response = self
            .files
            .get(&asset.url)
            .header("Accept", "application/octet-stream")
            .call()
            .map_err(|error| network(&error))?;
        match response.status().as_u16() {
            200 => {}
            403 | 429 => {
                return Err(Self::rate_limit(&response)
                    .map_or(ProviderError::Status(response.status().as_u16()), |retry_after| {
                        ProviderError::RateLimited { retry_after }
                    }));
            }
            status => return Err(ProviderError::Status(status)),
        }
        let mut reader = response
            .body_mut()
            .with_config()
            .limit(limit.saturating_add(1))
            .reader();
        copy_bounded(&mut reader, limit, sink, progress)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A scripted HTTP/1.1 server: each connection receives the next response and the
    /// request head is recorded.
    struct Server {
        base: String,
        requests: Arc<Mutex<Vec<String>>>,
    }

    fn serve(responses: Vec<String>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                seen.lock().expect("requests").push(head);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Server { base, requests }
    }

    fn response(status: &str, headers: &[&str], body: &str) -> String {
        let mut text = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        for header in headers {
            text.push_str(header);
            text.push_str("\r\n");
        }
        text.push_str("\r\n");
        text.push_str(body);
        text
    }

    fn repository() -> Repository {
        Repository::parse("example/screenglow").expect("repository")
    }

    const LISTING: &str = r#"[
      {"tag_name":"v0.2.0","name":"ScreenGlow 0.2.0","draft":false,"prerelease":false,"body":"Notes",
       "assets":[{"name":"ScreenGlow-0.2.0-manifest.json","size":10,
                  "browser_download_url":"https://github.com/example/screenglow/releases/download/v0.2.0/ScreenGlow-0.2.0-manifest.json"}]},
      {"tag_name":"v0.3.0-rc.1","name":null,"draft":false,"prerelease":true,"body":null,"assets":[]}
    ]"#;

    #[test]
    fn lists_releases_with_conditional_requests() {
        let server = serve(vec![
            response("200 OK", &["ETag: \"abc\""], LISTING),
            response("304 Not Modified", &["ETag: \"abc\""], ""),
        ]);
        let github = GitHub::for_test(&server.base, &repository());
        let Listing::Fresh { releases, etag } = github.releases(None).expect("listing") else {
            panic!("expected a fresh listing");
        };
        assert_eq!(etag.as_deref(), Some("\"abc\""));
        assert_eq!(releases.len(), 2);
        assert_eq!(releases[0].notes, "Notes");
        assert_eq!(releases[1].name, "v0.3.0-rc.1");
        assert_eq!(github.releases(etag.as_deref()), Ok(Listing::NotModified));
        let requests = server.requests.lock().expect("requests").clone();
        assert!(requests[0].starts_with("GET /repos/example/screenglow/releases?per_page=30 "));
        assert!(
            requests[0]
                .to_ascii_lowercase()
                .contains("user-agent: screenglow/")
        );
        assert!(!requests[0].to_ascii_lowercase().contains("authorization"));
        assert!(
            requests[1].contains("If-None-Match: \"abc\"") || requests[1].contains("if-none-match: \"abc\"")
        );
    }

    #[test]
    fn rate_limits_and_errors_are_reported() {
        let server = serve(vec![
            response(
                "403 Forbidden",
                &["x-ratelimit-remaining: 0", "x-ratelimit-reset: 1"],
                "{}",
            ),
            response("429 Too Many Requests", &["Retry-After: 120"], ""),
            response("500 Internal Server Error", &[], ""),
            response("200 OK", &[], "not json"),
        ]);
        let github = GitHub::for_test(&server.base, &repository());
        assert!(matches!(
            github.releases(None),
            Err(ProviderError::RateLimited { .. })
        ));
        assert_eq!(
            github.releases(None),
            Err(ProviderError::RateLimited {
                retry_after: Duration::from_mins(2)
            })
        );
        assert_eq!(github.releases(None), Err(ProviderError::Status(500)));
        assert!(matches!(github.releases(None), Err(ProviderError::Invalid(_))));
        // Nothing listens on this port any more: offline is an ordinary error.
        let offline = GitHub::for_test("http://127.0.0.1:9", &repository());
        assert!(matches!(offline.releases(None), Err(ProviderError::Network(_))));
    }

    #[test]
    fn downloads_are_bounded_and_limited_to_the_official_repository() {
        let server = serve(vec![
            response("200 OK", &[], "0123456789"),
            response("200 OK", &[], "0123456789"),
        ]);
        let github = GitHub::for_test(&server.base, &repository());
        let asset = |url: String| Asset {
            name: "a".into(),
            size: 10,
            url,
        };
        let official = format!("{}/example/screenglow/releases/download/v0.2.0/a", server.base);
        let mut sink = Vec::new();
        assert_eq!(
            github.download(&asset(official.clone()), 10, &mut sink, &mut |_| true),
            Ok(10)
        );
        assert_eq!(sink, b"0123456789");
        let mut sink = Vec::new();
        assert_eq!(
            github.download(&asset(official), 4, &mut sink, &mut |_| true),
            Err(ProviderError::TooLarge)
        );
        for foreign in [
            format!("{}/other/repo/releases/download/v0.2.0/a", server.base),
            format!("{}/example/screenglow/archive/refs/heads/main.zip", server.base),
            format!("{}/example/screenglow/releases/download/../../x", server.base),
            "https://example.com/screenglow.zip".to_owned(),
        ] {
            assert!(matches!(
                github.download(&asset(foreign), 10, &mut Vec::new(), &mut |_| true),
                Err(ProviderError::Untrusted(_))
            ));
        }
        let production = GitHub::new(&repository(), "0.1.0");
        assert!(matches!(
            production.download(
                &asset("http://github.com/example/screenglow/releases/download/v1/a".into()),
                10,
                &mut Vec::new(),
                &mut |_| true
            ),
            Err(ProviderError::Untrusted(_))
        ));
    }
}
