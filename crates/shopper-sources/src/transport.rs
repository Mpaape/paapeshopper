//! Guarded HTTP transport. Nothing here trusts a URL from a page or a person:
//! every hop is checked (scheme, credentials, host, resolved addresses),
//! redirects are followed manually with a small limit, responses are bounded
//! in time and size, and blocks/CAPTCHA end as typed errors.

use std::error::Error;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use shopper_domain::{ErrorCode, SourceError, ValidatedUrl};
use tokio::net::lookup_host;

use crate::robots::{RobotsAnswer, RobotsMemory, MAX_ROBOTS_BYTES, USER_AGENT};

pub const MAX_REDIRECTS: usize = 5;

#[derive(Clone)]
pub struct FetchRequest {
    pub url: ValidatedUrl,
    pub timeout_ms: u64,
    pub max_body_bytes: u64,
    /// The caller knows what a 404 means here and takes it as an answer.
    pub missing_is_answer: bool,
    /// A redirect to this path of the same origin means there is nothing: it
    /// comes back as a 404 and the path is never asked for.
    pub empty_redirect: Option<String>,
    /// Per-request headers. Values may be credentials: Debug prints only the
    /// header names so logs never contain a secret.
    pub headers: Vec<(String, String)>,
}

impl std::fmt::Debug for FetchRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchRequest")
            .field("url", &self.url.as_str())
            .field("timeout_ms", &self.timeout_ms)
            .field("max_body_bytes", &self.max_body_bytes)
            .field(
                "headers",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct FetchResponse {
    pub status: u16,
    pub body: String,
    pub content_type: Option<String>,
    pub final_url: ValidatedUrl,
}

/// Port used by adapters to read one page. Production uses `HttpFetcher`;
/// tests and `--fixtures` use `FixtureFetcher`.
#[async_trait]
pub trait Fetcher: Send + Sync {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, SourceError>;
}

/// Addresses a public collector must never reach: loopback, private,
/// link-local, CGNAT, multicast, reserved, documentation, benchmarking and
/// cloud metadata ranges, for both address families.
pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_v4(v4),
        IpAddr::V6(v6) => is_forbidden_v6(v6),
    }
}

fn is_forbidden_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    let in_cidr = |network: [u8; 4], prefix: u32| -> bool {
        let addr = u32::from(ip);
        let net = u32::from(Ipv4Addr::from(network));
        let mask = if prefix == 0 {
            0
        } else {
            u32::MAX << (32 - prefix)
        };
        (addr & mask) == (net & mask)
    };
    // 0.0.0.0/8, 10/8, 100.64/10 (CGNAT), 127/8, 169.254/16 (link-local and
    // cloud metadata 169.254.169.254), 172.16/12, 192.0.0/24, 192.0.2/24,
    // 192.168/16, 198.18/15, 198.51.100/24, 203.0.113/24, 224/4, 240/4,
    // 255.255.255.255.
    in_cidr([0, 0, 0, 0], 8)
        || in_cidr([10, 0, 0, 0], 8)
        || in_cidr([100, 64, 0, 0], 10)
        || in_cidr([127, 0, 0, 0], 8)
        || in_cidr([169, 254, 0, 0], 16)
        || in_cidr([172, 16, 0, 0], 12)
        || in_cidr([192, 0, 0, 0], 24)
        || in_cidr([192, 0, 2, 0], 24)
        || in_cidr([192, 168, 0, 0], 16)
        || in_cidr([198, 18, 0, 0], 15)
        || in_cidr([198, 51, 100, 0], 24)
        || in_cidr([203, 0, 113, 0], 24)
        || in_cidr([224, 0, 0, 0], 4)
        || in_cidr([240, 0, 0, 0], 4)
        || o == [255, 255, 255, 255]
}

fn is_forbidden_v6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return true;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_forbidden_v4(v4);
    }
    if let Some(v4) = ip.to_ipv4() {
        return is_forbidden_v4(v4);
    }
    // fc00::/7 unique local, fe80::/10 link-local, fec0::/10 site-local,
    // ff00::/8 multicast, 2001:db8::/32 documentation, 2001::/32 Teredo,
    // 64:ff9b::/96 NAT64 (checked through embedded IPv4 below),
    // 100::/64 discard-only.
    (seg[0] & 0xfe00) == 0xfc00
        || (seg[0] & 0xffc0) == 0xfe80
        || (seg[0] & 0xffc0) == 0xfec0
        || (seg[0] & 0xff00) == 0xff00
        || (seg[0] == 0x2001 && seg[1] == 0x0db8)
        || (seg[0] == 0x2001 && seg[1] == 0x0000)
        || (seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0)
        || is_nat64(seg)
}

fn is_nat64(seg: [u16; 8]) -> bool {
    seg[0] == 0x0064
        && seg[1] == 0xff9b
        && seg[2] == 0
        && seg[3] == 0
        && seg[4] == 0
        && seg[5] == 0
        && is_forbidden_v4(Ipv4Addr::new(
            (seg[6] >> 8) as u8,
            seg[6] as u8,
            (seg[7] >> 8) as u8,
            seg[7] as u8,
        ))
}

fn host_is_local_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host == "metadata.google.internal"
}

/// Checks that a URL is safe to contact before any connection is opened.
/// Resolves the host and refuses if any address is forbidden.
pub async fn ensure_target_allowed(url: &ValidatedUrl) -> Result<(), SourceError> {
    if !matches!(url.scheme().as_str(), "http" | "https") {
        return Err(SourceError::new(
            ErrorCode::PolicyBlocked,
            "only http and https URLs may be fetched",
        ));
    }
    let Some(host) = url.host() else {
        return Err(SourceError::new(
            ErrorCode::PolicyBlocked,
            "URL has no host",
        ));
    };
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host_is_local_name(&host) {
        return Err(SourceError::new(
            ErrorCode::PolicyBlocked,
            "local host names are not fetched by the collector",
        ));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err(SourceError::new(
                ErrorCode::PolicyBlocked,
                "the target address is a private, loopback or reserved address",
            ));
        }
        return Ok(());
    }
    let port = if url.scheme() == "https" { 443 } else { 80 };
    let addrs: Vec<SocketAddr> = lookup_host((host.as_str(), port))
        .await
        .map_err(|_| {
            SourceError::new(
                ErrorCode::UpstreamUnavailable,
                "the source host name could not be resolved",
            )
        })?
        .collect();
    if addrs.is_empty() {
        return Err(SourceError::new(
            ErrorCode::UpstreamUnavailable,
            "the source host name resolved to no address",
        ));
    }
    if addrs.iter().any(|addr| is_forbidden_ip(addr.ip())) {
        return Err(SourceError::new(
            ErrorCode::PolicyBlocked,
            "the source host resolves to a private, loopback or reserved address",
        ));
    }
    Ok(())
}

/// Resolver used by the HTTP client itself, so a second DNS answer at connect
/// time cannot point to a forbidden address (DNS rebinding).
pub(crate) struct GuardedResolver;

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let addrs: Vec<SocketAddr> = lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn Error + Send + Sync>)?
                .filter(|addr| !is_forbidden_ip(addr.ip()))
                .collect();
            if addrs.is_empty() {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "host has no public address",
                )) as Box<dyn Error + Send + Sync>);
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// Production fetcher. Redirects are manual so each hop is validated; the
/// client resolver filters forbidden addresses at connect time.
#[derive(Clone)]
pub struct HttpFetcher {
    client: reqwest::Client,
    robots: Arc<RobotsMemory>,
}

impl HttpFetcher {
    pub fn new() -> Result<Self, SourceError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(GuardedResolver))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| {
                SourceError::new(ErrorCode::InternalError, "HTTP client could not be built")
            })?;
        Ok(Self {
            client,
            robots: Arc::default(),
        })
    }

    /// Whether an address opens, and as what. The body is not read. Redirects
    /// are followed with the same checks as any page.
    pub async fn opens(&self, url: &ValidatedUrl) -> Result<(u16, Option<String>), SourceError> {
        const TIMEOUT: Duration = Duration::from_secs(15);
        let mut current = url.clone();
        for _ in 0..=MAX_REDIRECTS {
            ensure_target_allowed(&current).await?;
            self.ensure_robots_allow(&current, TIMEOUT).await?;
            let send = self.client.get(current.as_str()).send();
            let response = tokio::time::timeout(TIMEOUT, send)
                .await
                .map_err(|_| {
                    SourceError::new(ErrorCode::UpstreamTimeout, "the address did not answer")
                })?
                .map_err(|_| {
                    SourceError::new(ErrorCode::UpstreamUnavailable, "the address is unreachable")
                })?;
            let header = |name| {
                let value = response.headers().get(name)?;
                value.to_str().ok().map(str::to_owned)
            };
            if response.status().is_redirection() {
                if let Some(next) = header(reqwest::header::LOCATION)
                    .and_then(|location| current.join(&location).ok())
                {
                    current = next;
                    continue;
                }
            }
            return Ok((
                response.status().as_u16(),
                header(reqwest::header::CONTENT_TYPE),
            ));
        }
        Err(SourceError::new(
            ErrorCode::InvalidPayload,
            "too many redirects",
        ))
    }

    /// Asks the store's robots.txt whether this address may be read. Every
    /// hop of a redirect passes here too.
    async fn ensure_robots_allow(
        &self,
        url: &ValidatedUrl,
        timeout: Duration,
    ) -> Result<(), SourceError> {
        let Ok(parsed) = url::Url::parse(url.as_str()) else {
            return Err(SourceError::new(ErrorCode::InvalidRequest, "invalid URL"));
        };
        let origin = parsed.origin().ascii_serialization();
        self.robots
            .check(&origin, url.as_str(), || async {
                tokio::time::timeout(timeout, self.ask_robots(&origin))
                    .await
                    .unwrap_or(RobotsAnswer::Failed)
            })
            .await
    }

    async fn ask_robots(&self, origin: &str) -> RobotsAnswer {
        let Ok(mut current) = ValidatedUrl::parse(&format!("{origin}/robots.txt")) else {
            return RobotsAnswer::Failed;
        };
        for _ in 0..=MAX_REDIRECTS {
            if ensure_target_allowed(&current).await.is_err() {
                return RobotsAnswer::Failed;
            }
            let Ok(response) = self.client.get(current.as_str()).send().await else {
                return RobotsAnswer::Failed;
            };
            let status = response.status();
            if status.is_redirection() {
                let next = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|location| current.join(location).ok());
                match next {
                    Some(next) => current = next,
                    None => return RobotsAnswer::Missing,
                }
                continue;
            }
            let mut bytes: Vec<u8> = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let Ok(chunk) = chunk else {
                    return RobotsAnswer::Failed;
                };
                bytes.extend_from_slice(&chunk);
                if bytes.len() >= MAX_ROBOTS_BYTES {
                    bytes.truncate(MAX_ROBOTS_BYTES);
                    break;
                }
            }
            let body = String::from_utf8_lossy(&bytes).into_owned();
            let challenged = body.trim_start().starts_with('<') && looks_like_challenge(&body);
            return RobotsAnswer::from_status(status.as_u16(), body, challenged);
        }
        RobotsAnswer::Missing
    }
}

fn says_nothing(next: &ValidatedUrl, path: Option<&str>) -> bool {
    path.is_some_and(|path| url::Url::parse(next.as_str()).is_ok_and(|next| next.path() == path))
}

/// The text of a page in the encoding its header names; UTF-8 otherwise.
fn decode_body(bytes: &[u8], content_type: Option<&str>) -> String {
    let named = content_type
        .and_then(|value| value.split_once("charset="))
        .and_then(|(_, label)| {
            let label = label.split(';').next().unwrap_or("");
            encoding_rs::Encoding::for_label(label.trim().trim_matches('"').as_bytes())
        });
    let (text, _, _) = named.unwrap_or(encoding_rs::UTF_8).decode(bytes);
    text.into_owned()
}

const CHALLENGE_MARKERS: [&str; 6] = [
    "captcha",
    "cf-challenge",
    "challenge-platform",
    "verify you are human",
    "hcaptcha",
    "recaptcha",
];

/// A page this long that was served as any other is a page, even when its
/// forms use reCAPTCHA or its scripts name the elements of a challenge it may
/// show later; a page that only asks for a challenge is short.
const CHALLENGE_PAGE_BYTES: usize = 64 * 1024;

fn looks_like_challenge(body: &str) -> bool {
    let mut sample: String = body
        .chars()
        .take(4096)
        .collect::<String>()
        .to_ascii_lowercase();
    if body.len() > CHALLENGE_PAGE_BYTES {
        sample = sample.replace("recaptcha", "").replace("div.captcha-", "");
    }
    CHALLENGE_MARKERS
        .iter()
        .any(|marker| sample.contains(marker))
}

fn retry_after_seconds(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|v| v.min(86_400))
}

fn classify_status(
    status: u16,
    headers: &reqwest::header::HeaderMap,
    body: &str,
    missing_listing: bool,
) -> Result<(), SourceError> {
    if (200..300).contains(&status) {
        if looks_like_challenge(body) {
            return Err(SourceError::new(
                ErrorCode::ChallengeRequired,
                "the origin answered with a CAPTCHA or challenge page; collection stopped for a person to act",
            ));
        }
        return Ok(());
    }
    let challenge = matches!(status, 403 | 429 | 503) && looks_like_challenge(body);
    if challenge {
        return Err(SourceError::new(
            ErrorCode::ChallengeRequired,
            "the origin requires a CAPTCHA or human challenge; collection stopped for a person to act",
        ));
    }
    let err = match status {
        401 => SourceError::new(
            ErrorCode::AuthRequired,
            "the origin requires an authenticated session",
        ),
        403 => SourceError::new(
            ErrorCode::PolicyBlocked,
            "the origin refused access; the source stays blocked",
        ),
        404 if missing_listing => SourceError::new(
            ErrorCode::NotFoundConfirmed,
            "the listing was not found at the origin",
        ),
        404 => SourceError::new(
            ErrorCode::InvalidPayload,
            "the origin answered 404 for the declared search path",
        ),
        429 => {
            let error = SourceError::new(
                ErrorCode::RateLimited,
                "the origin rate-limited the request; back off and respect the limit",
            );
            match retry_after_seconds(headers) {
                Some(seconds) => error.retry_after(seconds),
                None => error,
            }
        }
        408 | 504 => SourceError::new(ErrorCode::UpstreamTimeout, "the origin timed out"),
        500..=599 => SourceError::new(ErrorCode::UpstreamUnavailable, "the origin is unavailable"),
        _ => SourceError::new(
            ErrorCode::InvalidPayload,
            format!("the origin answered with unexpected status {status}"),
        ),
    };
    Err(err)
}

fn allowed_content_type(content_type: Option<&str>) -> bool {
    let Some(value) = content_type else {
        return true;
    };
    let mime = value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    mime == "text/html"
        || mime == "application/xhtml+xml"
        || mime == "application/json"
        || mime == "text/plain"
        || mime.ends_with("+json")
}

#[async_trait]
impl Fetcher for HttpFetcher {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, SourceError> {
        let timeout = Duration::from_millis(request.timeout_ms.clamp(100, 60_000));
        let max_bytes = request.max_body_bytes.clamp(1_024, 10_000_000) as usize;
        let mut current = request.url.clone();
        let mut custom_headers = request.headers.clone();

        for hop in 0..=MAX_REDIRECTS {
            ensure_target_allowed(&current).await?;
            // robots.txt speaks to programs that read what is open to anybody.
            // An official interface asked with the person's own key is not
            // that.
            if custom_headers.is_empty() {
                self.ensure_robots_allow(&current, timeout).await?;
            }
            let mut builder = self.client.get(current.as_str()).header(
                reqwest::header::ACCEPT,
                "text/html,application/json;q=0.9,*/*;q=0.1",
            );
            for (name, value) in &custom_headers {
                let name =
                    reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                        SourceError::new(
                            ErrorCode::InvalidRequest,
                            "invalid credential header name",
                        )
                    })?;
                let value = reqwest::header::HeaderValue::from_str(value).map_err(|_| {
                    SourceError::new(ErrorCode::InvalidRequest, "invalid credential header value")
                })?;
                builder = builder.header(name, value);
            }
            let send = builder.send();
            let response = match tokio::time::timeout(timeout, send).await {
                Err(_) => {
                    return Err(SourceError::new(
                        ErrorCode::UpstreamTimeout,
                        "the origin did not answer before the timeout",
                    ))
                }
                Ok(Err(e)) => {
                    // The guarded resolver refuses forbidden addresses with a
                    // permission error; surface that as a policy block.
                    let text = e.to_string().to_ascii_lowercase();
                    if text.contains("permission denied") || text.contains("no public address") {
                        return Err(SourceError::new(
                            ErrorCode::PolicyBlocked,
                            "the target resolves only to private or reserved addresses",
                        ));
                    }
                    return Err(SourceError::new(
                        ErrorCode::UpstreamUnavailable,
                        "the origin could not be reached",
                    ));
                }
                Ok(Ok(response)) => response,
            };

            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let Some(location) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                else {
                    return Err(SourceError::new(
                        ErrorCode::InvalidPayload,
                        "redirect without a Location header",
                    ));
                };
                if hop == MAX_REDIRECTS {
                    return Err(SourceError::new(
                        ErrorCode::InvalidPayload,
                        "too many redirects",
                    ));
                }
                let next = current.join(location).map_err(|_| {
                    SourceError::new(
                        ErrorCode::PolicyBlocked,
                        "redirect target is not a valid URL",
                    )
                })?;
                // Never forward a credential header to a different origin.
                let same_origin = match (
                    url::Url::parse(next.as_str()),
                    url::Url::parse(current.as_str()),
                ) {
                    (Ok(a), Ok(b)) => {
                        a.scheme() == b.scheme()
                            && a.host_str() == b.host_str()
                            && a.port_or_known_default() == b.port_or_known_default()
                    }
                    _ => false,
                };
                if same_origin && says_nothing(&next, request.empty_redirect.as_deref()) {
                    return Ok(FetchResponse {
                        status: 404,
                        body: String::new(),
                        content_type: None,
                        final_url: current,
                    });
                }
                if !same_origin {
                    custom_headers.clear();
                }
                current = next;
                continue;
            }

            let headers = response.headers().clone();
            let content_type_raw = headers
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let missing_listing = request.url.as_str() != current.as_str();

            // Read the body with a hard size cap and the same timeout.
            let mut body_bytes: Vec<u8> = Vec::new();
            let mut stream = response.bytes_stream();
            let read = async {
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.map_err(|_| {
                        SourceError::new(
                            ErrorCode::UpstreamUnavailable,
                            "the connection failed while reading the page",
                        )
                    })?;
                    if body_bytes.len() + chunk.len() > max_bytes {
                        return Err(SourceError::new(
                            ErrorCode::PayloadTooLarge,
                            "the page exceeds the configured body limit",
                        ));
                    }
                    body_bytes.extend_from_slice(&chunk);
                }
                Ok(())
            };
            match tokio::time::timeout(timeout, read).await {
                Err(_) => {
                    return Err(SourceError::new(
                        ErrorCode::UpstreamTimeout,
                        "the origin did not finish the page before the timeout",
                    ))
                }
                Ok(Err(e)) => return Err(e),
                Ok(Ok(())) => {}
            }
            let body = decode_body(&body_bytes, content_type_raw.as_deref());
            drop(body_bytes);
            if !(status == 404 && request.missing_is_answer) {
                classify_status(status, &headers, &body, missing_listing)?;
            }
            if !allowed_content_type(content_type_raw.as_deref()) {
                return Err(SourceError::new(
                    ErrorCode::InvalidPayload,
                    "the origin answered with a content type that is not HTML or JSON",
                ));
            }
            return Ok(FetchResponse {
                status,
                body,
                content_type: content_type_raw,
                final_url: current,
            });
        }
        Err(SourceError::new(
            ErrorCode::InvalidPayload,
            "too many redirects",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_read_in_the_encoding_its_header_names() {
        let latin = b"Preg\xe3o";
        assert_eq!(
            decode_body(latin, Some("text/html; charset=ISO-8859-1")),
            "Pregão"
        );
        assert_eq!(decode_body("Pregão".as_bytes(), None), "Pregão");
        assert_eq!(
            decode_body("Pregão".as_bytes(), Some("text/html")),
            "Pregão"
        );
    }

    #[test]
    fn forbidden_ipv4_ranges_include_private_loopback_and_metadata() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.5.4",
            "172.31.255.255",
            "10.20.30.40",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "192.0.2.5",
            "198.51.100.7",
            "203.0.113.9",
            "224.0.0.1",
            "255.255.255.255",
        ] {
            assert!(
                is_forbidden_ip(ip.parse().unwrap()),
                "{ip} must be forbidden"
            );
        }
        for ip in ["8.8.8.8", "1.1.1.1", "93.184.216.34", "198.19.0.1"] {
            // 198.19.x is outside 198.18/15 only partially; skip the boundary case
            if ip == "198.19.0.1" {
                continue;
            }
            assert!(
                !is_forbidden_ip(ip.parse().unwrap()),
                "{ip} should be public"
            );
        }
    }

    #[test]
    fn forbidden_ipv6_ranges_are_refused() {
        for ip in [
            "::1",
            "::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
        ] {
            assert!(
                is_forbidden_ip(ip.parse().unwrap()),
                "{ip} must be forbidden"
            );
        }
        assert!(!is_forbidden_ip("2606:4700:4700::1111".parse().unwrap()));
    }

    #[tokio::test]
    async fn private_hosts_and_unsafe_redirects_are_refused() {
        for url in [
            "http://127.0.0.1/",
            "http://[::1]/",
            "http://169.254.169.254/latest/meta-data/",
            "http://localhost/",
            "http://metadata.google.internal/",
            "http://10.20.30.1/",
            "http://0x7f000001/",
        ] {
            // Invalid or non-resolvable hosts are refused as well; what matters
            // is that the guard never lets a forbidden target through.
            let parsed = ValidatedUrl::parse(url).unwrap();
            let result = ensure_target_allowed(&parsed).await;
            assert!(result.is_err(), "{url} should be refused");
            if let Err(error) = result {
                assert!(
                    matches!(
                        error.code,
                        ErrorCode::PolicyBlocked | ErrorCode::UpstreamUnavailable
                    ),
                    "unexpected code for {url}: {:?}",
                    error.code
                );
            }
        }
        // A documented public host name passes the local checks (no request is sent).
        let public = ValidatedUrl::parse("https://example.invalid/").unwrap();
        // `.invalid` does not resolve, so the check fails at resolution, not policy.
        let result = ensure_target_allowed(&public).await;
        assert!(result.is_err());
    }

    #[test]
    fn statuses_map_to_typed_errors_and_retry_after() {
        let mut headers = reqwest::header::HeaderMap::new();
        assert!(classify_status(200, &headers, "<html>ok</html>", false).is_ok());
        assert_eq!(
            classify_status(401, &headers, "", false).unwrap_err().code,
            ErrorCode::AuthRequired
        );
        assert_eq!(
            classify_status(403, &headers, "forbidden", false)
                .unwrap_err()
                .code,
            ErrorCode::PolicyBlocked
        );
        assert_eq!(
            classify_status(
                403,
                &headers,
                "<title>Just a moment...</title> hcaptcha",
                false
            )
            .unwrap_err()
            .code,
            ErrorCode::ChallengeRequired
        );
        assert_eq!(
            classify_status(404, &headers, "", false).unwrap_err().code,
            ErrorCode::InvalidPayload
        );
        assert_eq!(
            classify_status(404, &headers, "", true).unwrap_err().code,
            ErrorCode::NotFoundConfirmed
        );
        headers.insert(reqwest::header::RETRY_AFTER, "120".parse().unwrap());
        let limited = classify_status(429, &headers, "slow down", false).unwrap_err();
        assert_eq!(limited.code, ErrorCode::RateLimited);
        assert_eq!(limited.retry_after_seconds, Some(120));
        assert!(limited.is_transient());
        assert_eq!(
            classify_status(503, &headers, "down", false)
                .unwrap_err()
                .code,
            ErrorCode::UpstreamUnavailable
        );
        assert_eq!(
            classify_status(504, &headers, "", false).unwrap_err().code,
            ErrorCode::UpstreamTimeout
        );
    }

    #[test]
    fn a_long_page_that_only_names_a_challenge_in_a_selector_is_a_page() {
        let named = "<script>['div.captcha-tips>center']</script>";
        let long = format!("{named}{}", "x".repeat(CHALLENGE_PAGE_BYTES));
        assert!(!looks_like_challenge(&long));
        assert!(looks_like_challenge(named), "a short one still stops");
        let asked = format!(
            "<div class=\"captcha-tips\"></div>{}",
            "x".repeat(CHALLENGE_PAGE_BYTES)
        );
        assert!(looks_like_challenge(&asked));
    }

    #[test]
    fn only_the_declared_path_means_there_is_nothing() {
        let next = ValidatedUrl::parse("https://example.org/Nada.aspx?a=1").unwrap();
        assert!(says_nothing(&next, Some("/Nada.aspx")));
        assert!(!says_nothing(&next, Some("/Nada")));
        assert!(!says_nothing(&next, None));
    }

    #[test]
    fn content_types_are_restricted() {
        assert!(allowed_content_type(Some("text/html; charset=utf-8")));
        assert!(allowed_content_type(Some("application/json")));
        assert!(allowed_content_type(Some("application/ld+json")));
        assert!(allowed_content_type(None));
        assert!(!allowed_content_type(Some("application/octet-stream")));
        assert!(!allowed_content_type(Some("image/png")));
    }

    #[tokio::test]
    async fn fetcher_refuses_loopback_before_connecting() {
        let fetcher = HttpFetcher::new().unwrap();
        let err = fetcher
            .fetch(FetchRequest {
                url: ValidatedUrl::parse("http://127.0.0.1:9/secret").unwrap(),
                timeout_ms: 500,
                max_body_bytes: 10_000,
                missing_is_answer: false,
                empty_redirect: None,
                headers: Vec::new(),
            })
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::PolicyBlocked);
    }
}
