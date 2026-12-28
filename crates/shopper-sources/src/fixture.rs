//! Fixture transport: serves synthetic pages from `fixtures/` for tests and
//! for local exploration started with an explicit `--fixtures` flag. Never
//! reaches the network. Fixture origins live on `example.invalid`.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use shopper_domain::{ErrorCode, SourceError, ValidatedUrl};

use crate::transport::{FetchRequest, FetchResponse, Fetcher};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    host: String,
    path: String,
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    q_contains: Option<String>,
    file: String,
    #[serde(default)]
    status: Option<u16>,
    #[serde(default)]
    content_type: Option<String>,
    /// Optional credential header the route requires (fixture test origins).
    #[serde(default)]
    require_header: Option<String>,
    #[serde(default)]
    require_value: Option<String>,
}

pub struct FixtureFetcher {
    root: PathBuf,
    routes: Vec<Route>,
}

impl FixtureFetcher {
    /// Loads `routes.json` from the fixture root.
    pub fn load(root: &Path) -> Result<Self, SourceError> {
        let routes_path = root.join("routes.json");
        let text = fs::read_to_string(&routes_path).map_err(|e| {
            SourceError::new(
                ErrorCode::InvalidPayload,
                format!("fixture routes could not be read: {e}"),
            )
        })?;
        let routes: Vec<Route> = serde_json::from_str(&text).map_err(|e| {
            SourceError::new(
                ErrorCode::InvalidPayload,
                format!("fixture routes are not valid JSON: {e}"),
            )
        })?;
        for route in &routes {
            let path = Path::new(&route.file);
            if path.is_absolute()
                || path.components().any(|c| {
                    matches!(
                        c,
                        Component::ParentDir | Component::RootDir | Component::Prefix(_)
                    )
                })
            {
                return Err(SourceError::new(
                    ErrorCode::InvalidPayload,
                    "fixture route file must be a relative path inside the fixture root",
                ));
            }
        }
        Ok(Self {
            root: root.to_path_buf(),
            routes,
        })
    }

    fn find_route<'a>(&'a self, url: &ValidatedUrl) -> Option<&'a Route> {
        let parsed = url::Url::parse(url.as_str()).ok()?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        let path = percent_decode_str(parsed.path())
            .decode_utf8_lossy()
            .into_owned();
        let mut page = 1u32;
        let mut q = String::new();
        for (key, value) in parsed.query_pairs() {
            match key.as_ref() {
                "page" | "pagina" | "p" => {
                    if let Ok(parsed_page) = value.parse::<u32>() {
                        page = parsed_page;
                    }
                }
                "q" | "query" | "busca" => q = value.to_ascii_lowercase(),
                _ => {}
            }
        }
        self.routes.iter().find(|route| {
            route.host.eq_ignore_ascii_case(&host)
                && route.path == path
                && route.page.is_none_or(|p| p == page)
                && route
                    .q_contains
                    .as_ref()
                    .is_none_or(|needle| q.contains(&needle.to_ascii_lowercase()))
        })
    }
}

#[async_trait]
impl Fetcher for FixtureFetcher {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, SourceError> {
        let Some(route) = self.find_route(&request.url) else {
            return Err(SourceError::new(
                ErrorCode::NotFoundConfirmed,
                "no fixture route matches this request",
            ));
        };
        if let Some(name) = &route.require_header {
            let expected = route.require_value.as_deref().ok_or_else(|| {
                SourceError::new(
                    ErrorCode::InvalidPayload,
                    "fixture route has require_header without require_value",
                )
            })?;
            let supplied = request
                .headers
                .iter()
                .find(|(header, _)| header.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str());
            if supplied != Some(expected) {
                return Err(SourceError::new(
                    ErrorCode::AuthRequired,
                    "fixture origin refused the credential header",
                ));
            }
        }
        let status = route.status.unwrap_or(200);
        let file = self.root.join(&route.file);
        let body = fs::read(&file).map_err(|_| {
            SourceError::new(
                ErrorCode::InvalidPayload,
                format!("fixture file '{}' is missing", route.file),
            )
        })?;
        if body.len() as u64 > request.max_body_bytes {
            return Err(SourceError::new(
                ErrorCode::PayloadTooLarge,
                "the fixture page exceeds the configured body limit",
            ));
        }
        let body = String::from_utf8_lossy(&body).into_owned();
        match status {
            401 => {
                return Err(SourceError::new(
                    ErrorCode::AuthRequired,
                    "fixture answers that the origin requires a session",
                ))
            }
            403 => {
                return Err(SourceError::new(
                    ErrorCode::PolicyBlocked,
                    "fixture answers that access is refused",
                ))
            }
            404 => {
                return Err(SourceError::new(
                    ErrorCode::NotFoundConfirmed,
                    "fixture answers not found",
                ))
            }
            429 => {
                return Err(SourceError::new(
                    ErrorCode::RateLimited,
                    "fixture answers rate limited",
                )
                .retry_after(60))
            }
            500..=599 => {
                return Err(SourceError::new(
                    ErrorCode::UpstreamUnavailable,
                    "fixture answers upstream unavailable",
                ))
            }
            200..=299 => {}
            other => {
                return Err(SourceError::new(
                    ErrorCode::InvalidPayload,
                    format!("fixture answered status {other}"),
                ))
            }
        }
        let content_type = route.content_type.clone().or_else(|| {
            if route.file.ends_with(".json") {
                Some("application/json".to_owned())
            } else {
                Some("text/html; charset=utf-8".to_owned())
            }
        });
        Ok(FetchResponse {
            status,
            body,
            content_type,
            final_url: request.url.clone(),
        })
    }
}

/// Convenience for tests that build an in-memory fetcher from a list of
/// route triples. The fixture root is only read at construction.
pub fn shared(root: &Path) -> Result<Arc<FixtureFetcher>, SourceError> {
    Ok(Arc::new(FixtureFetcher::load(root)?))
}
