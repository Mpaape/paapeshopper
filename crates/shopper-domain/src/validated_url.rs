//! URLs that are safe to hand to a client: http or https, a host, no
//! credentials, bounded length. Host-level policy (allowlists and private
//! address rejection) belongs to the transport, not here.

use std::fmt;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::DomainError;

pub const MAX_URL_LEN: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ValidatedUrl(String);

impl ValidatedUrl {
    pub fn parse(input: &str) -> Result<Self, DomainError> {
        let trimmed = input.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_URL_LEN {
            return Err(DomainError::invalid("URL is empty or too long"));
        }
        let url = Url::parse(trimmed).map_err(|_| DomainError::invalid("invalid URL"))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(DomainError::invalid("URL scheme must be http or https"));
        }
        if url.host_str().is_none() {
            return Err(DomainError::invalid("URL has no host"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(DomainError::invalid("URL must not carry credentials"));
        }
        Ok(Self(Self::canonicalize(&url)))
    }

    /// Canonical form for identity: lowercase scheme and host (done by `Url`),
    /// no fragment, no default port. Query parameters are kept because they
    /// can identify the variant or the listing.
    fn canonicalize(url: &Url) -> String {
        let mut clean = url.clone();
        clean.set_fragment(None);
        clean.to_string()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn host(&self) -> Option<String> {
        Url::parse(&self.0)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
    }

    pub fn scheme(&self) -> String {
        Url::parse(&self.0)
            .map(|u| u.scheme().to_owned())
            .unwrap_or_default()
    }

    /// Resolves a possibly relative reference against this URL.
    pub fn join(&self, reference: &str) -> Result<Self, DomainError> {
        let base = Url::parse(&self.0).map_err(|_| DomainError::invalid("invalid base URL"))?;
        let joined = base
            .join(reference.trim())
            .map_err(|_| DomainError::invalid("invalid URL reference"))?;
        Self::parse(joined.as_str())
    }
}

impl fmt::Display for ValidatedUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for ValidatedUrl {
    type Error = DomainError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<ValidatedUrl> for String {
    fn from(value: ValidatedUrl) -> Self {
        value.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_http_and_https_without_credentials() {
        let url = ValidatedUrl::parse("HTTPS://Example.INVALID:443/a/b?x=1#frag").unwrap();
        assert_eq!(url.as_str(), "https://example.invalid/a/b?x=1");
        assert_eq!(url.host().as_deref(), Some("example.invalid"));
        assert!(ValidatedUrl::parse("http://example.invalid/a").is_ok());
        assert!(ValidatedUrl::parse("javascript:alert(1)").is_err());
        assert!(ValidatedUrl::parse("ftp://example.invalid/a").is_err());
        assert!(ValidatedUrl::parse("https://user:pass@example.invalid/").is_err());
        assert!(ValidatedUrl::parse("not a url").is_err());
        assert!(ValidatedUrl::parse("https://example.invalid/").is_ok());
        assert!(
            ValidatedUrl::parse(&format!("https://example.invalid/{}", "a".repeat(3000))).is_err()
        );
    }

    #[test]
    fn joins_relative_references() {
        let base = ValidatedUrl::parse("https://example.invalid/busca?q=1").unwrap();
        assert_eq!(
            base.join("/item/2").unwrap().as_str(),
            "https://example.invalid/item/2"
        );
        assert!(base.join("javascript:alert(1)").is_err());
    }

    #[test]
    fn canonical_keeps_variant_query_and_drops_fragment() {
        let a = ValidatedUrl::parse("https://example.invalid/p?voltage=127#x").unwrap();
        let b = ValidatedUrl::parse("https://example.invalid/p?voltage=127").unwrap();
        let c = ValidatedUrl::parse("https://example.invalid/p?voltage=220").unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
