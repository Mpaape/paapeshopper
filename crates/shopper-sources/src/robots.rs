//! What a store's robots.txt says about each address, asked before the
//! address is. The answer is kept for a day, so a store that changes its mind
//! is heard without a new release.
//!
//! A robots.txt that is missing allows everything (RFC 9309). One that is
//! refused (401, 403, 429 or a challenge) is taken as a refusal of the store,
//! which is stricter than the RFC asks; one that fails means "not now".

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use robotstxt::DefaultMatcher;
use shopper_domain::{ErrorCode, SourceError};
use tokio::sync::Mutex;
use tokio::time::Instant;

/// The name this program gives itself. A store that wants to talk to it in
/// robots.txt uses the first word. It says what the program is and nothing
/// about who runs it.
pub const AGENT_NAME: &str = "shopper-reader";
pub const USER_AGENT: &str = "shopper-reader/0.2 (self-hosted price search)";

/// Google reads this much of a robots.txt; nobody needs more.
pub const MAX_ROBOTS_BYTES: usize = 500 * 1024;
const KEPT_FOR: Duration = Duration::from_secs(24 * 3600);
const FAILURE_KEPT_FOR: Duration = Duration::from_secs(10 * 60);

/// What came back when robots.txt was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RobotsAnswer {
    Rules(String),
    /// There is none: every address is open.
    Missing,
    /// The store refused to show it, with this status.
    Refused(u16),
    /// It could not be read now.
    Failed,
}

impl RobotsAnswer {
    pub fn from_status(status: u16, body: String, challenged: bool) -> Self {
        match status {
            _ if challenged => Self::Refused(status),
            200..=299 => Self::Rules(in_ascii(&body)),
            401 | 403 | 429 => Self::Refused(status),
            400..=499 => Self::Missing,
            _ => Self::Failed,
        }
    }

    /// Whether `url` may be read.
    pub fn check(&self, url: &str) -> Result<(), SourceError> {
        let (code, message) = match self {
            Self::Missing => return Ok(()),
            Self::Refused(status) => {
                return Err(SourceError::new(
                    ErrorCode::PolicyBlocked,
                    format!(
                    "the store refused to show its robots.txt ({status}); nothing else was asked"
                ),
                ))
            }
            Self::Rules(rules) => {
                if DefaultMatcher::default().one_agent_allowed_by_robots(rules, AGENT_NAME, url) {
                    return Ok(());
                }
                (
                    ErrorCode::PolicyBlocked,
                    "the store's robots.txt does not allow this address",
                )
            }
            Self::Failed => (
                ErrorCode::UpstreamUnavailable,
                "the store's robots.txt could not be read, so nothing else was asked",
            ),
        };
        Err(SourceError::new(code, message))
    }
}

/// Paths are compared in the form they travel in, so anything outside ASCII is
/// written as its escaped bytes. The parser also cuts long lines by bytes and
/// must never meet half a letter: the file is written by strangers.
fn in_ascii(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            plain.push(c);
        } else {
            let mut bytes = [0; 4];
            for byte in c.encode_utf8(&mut bytes).bytes() {
                plain.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    plain
}

type Kept = Arc<Mutex<Option<(Instant, RobotsAnswer)>>>;

/// Answers by origin (`https://host`), each asked by one caller at a time.
#[derive(Default)]
pub struct RobotsMemory {
    origins: Mutex<HashMap<String, Kept>>,
}

impl RobotsMemory {
    pub async fn check<F, Fut>(&self, origin: &str, url: &str, ask: F) -> Result<(), SourceError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = RobotsAnswer>,
    {
        let kept = {
            let mut origins = self.origins.lock().await;
            origins.entry(origin.to_owned()).or_default().clone()
        };
        let mut kept = kept.lock().await;
        if let Some((until, answer)) = kept.as_ref() {
            if Instant::now() < *until {
                return answer.check(url);
            }
        }
        let answer = ask().await;
        let life = match answer {
            RobotsAnswer::Failed => FAILURE_KEPT_FOR,
            _ => KEPT_FOR,
        };
        let verdict = answer.check(url);
        *kept = Some((Instant::now() + life, answer));
        verdict
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: &str = "User-agent: GPTBot\nDisallow: /\n\nUser-agent: *\nDisallow: /busca\nDisallow: /*?ft=\nAllow: /busca/lojas\n";

    fn allows(rules: &str, path: &str) -> bool {
        RobotsAnswer::Rules(rules.to_owned())
            .check(&format!("https://example.invalid{path}"))
            .is_ok()
    }

    #[test]
    fn an_address_the_store_closes_is_not_read() {
        assert!(allows(RULES, "/api/search?query=ssd"));
        assert!(!allows(RULES, "/busca?q=ssd"));
        assert!(!allows(RULES, "/api/search?ft=ssd"));
        assert!(allows(RULES, "/busca/lojas"));
        assert!(!allows("User-agent: *\nDisallow: /", "/"));
        assert!(allows("", "/anything"));
        assert!(!allows("User-agent: shopper-reader\nDisallow: /", "/x"));
        // A store that answers its front page here has written no rule.
        assert!(allows("<!doctype html><html></html>", "/x"));
    }

    #[test]
    fn a_long_line_of_broken_letters_is_read_without_falling() {
        let body = format!(
            "User-agent: *\nDisallow: /caf\u{e9}\n# {}\n",
            "\u{fffd}".repeat(9000)
        );
        let rules = RobotsAnswer::from_status(200, body, false);
        assert!(rules.check("https://example.invalid/caf%C3%A9/1").is_err());
        assert!(rules.check("https://example.invalid/x").is_ok());
    }

    #[test]
    fn a_refused_file_is_a_refusal_and_a_missing_one_is_not() {
        let answer = |status| RobotsAnswer::from_status(status, String::new(), false);
        assert_eq!(answer(404), RobotsAnswer::Missing);
        for refused in [401, 403, 429] {
            let error = answer(refused)
                .check("https://example.invalid/")
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::PolicyBlocked);
        }
        assert_eq!(
            RobotsAnswer::from_status(200, "captcha".into(), true),
            RobotsAnswer::Refused(200)
        );
        let error = answer(503).check("https://example.invalid/").unwrap_err();
        assert_eq!(error.code, ErrorCode::UpstreamUnavailable);
    }

    #[tokio::test(start_paused = true)]
    async fn the_file_is_asked_once_a_day_and_a_failure_sooner() {
        let memory = RobotsMemory::default();
        let asked = std::sync::atomic::AtomicU32::new(0);
        let ask = |answer: RobotsAnswer| {
            asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            std::future::ready(answer)
        };
        let origin = "https://example.invalid";
        let page = "https://example.invalid/x";
        let failed = memory
            .check(origin, page, || ask(RobotsAnswer::Failed))
            .await;
        assert!(failed.is_err());
        let still = memory
            .check(origin, page, || ask(RobotsAnswer::Missing))
            .await;
        assert!(still.is_err());
        tokio::time::advance(FAILURE_KEPT_FOR).await;
        for _ in 0..3 {
            memory
                .check(origin, page, || ask(RobotsAnswer::Missing))
                .await
                .unwrap();
        }
        assert_eq!(asked.load(std::sync::atomic::Ordering::Relaxed), 2);
    }
}
