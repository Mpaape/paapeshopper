//! Who a request comes from: a person paapeOS vouched for through the reverse
//! proxy, or the owner of a personal token kept in a cookie.
//!
//! The names a proxy tells are believed only when both hold: the connection
//! comes from a configured address, and the request carries the secret only
//! the proxy and this server know. paapeOS signs nothing in its identity
//! headers (its ADR 85), so an address alone would let any program of the
//! proxy's machine be whoever it says.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use ipnet::IpNet;
use shopper_domain::auth::{Principal, Scope};
use shopper_engine::devices::Asker;
use shopper_engine::Engine;

use crate::{constant_time_eq, cookie_token, SESSION_COOKIE};

/// The name a person signs in to paapeOS with, told by the proxy.
pub const HEADER_USER: &str = "remote-user";
/// The role in paapeOS: `operator`, `viewer` or `member`.
pub const HEADER_GROUPS: &str = "remote-groups";
/// The secret the proxy adds to every request it lets through.
pub const HEADER_PROOF: &str = "x-shopper-proxy-proof";

const MIN_SECRET_CHARS: usize = 32;

/// Which proxy may say who a person is.
#[derive(Clone)]
pub struct ProxyTrust {
    proxies: Vec<IpNet>,
    secret: String,
}

impl std::fmt::Debug for ProxyTrust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyTrust")
            .field("proxies", &self.proxies)
            .finish_non_exhaustive()
    }
}

impl ProxyTrust {
    /// `proxies` is a comma-separated list of addresses or networks.
    pub fn new(proxies: &str, secret: &str) -> Result<Self, String> {
        let proxies = proxies
            .split(',')
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| {
                text.parse::<IpNet>()
                    .or_else(|_| text.parse::<IpAddr>().map(IpNet::from))
                    .map_err(|_| format!("'{text}' is not an address or a network"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if proxies.is_empty() {
            return Err("name at least one address of the reverse proxy".into());
        }
        if proxies.iter().any(|net| net.prefix_len() == 0) {
            return Err("a network of every address trusts anybody".into());
        }
        let secret = secret.trim().to_owned();
        if secret.len() < MIN_SECRET_CHARS {
            return Err(format!(
                "the proxy secret needs at least {MIN_SECRET_CHARS} characters"
            ));
        }
        Ok(Self { proxies, secret })
    }

    fn knows(&self, peer: IpAddr) -> bool {
        let peer = peer.to_canonical();
        self.proxies.iter().any(|net| net.contains(&peer))
    }

    /// What the headers of one request are worth.
    fn read(&self, peer: Option<IpAddr>, headers: &HeaderMap) -> Word {
        if !headers.contains_key(HEADER_USER) || !peer.is_some_and(|peer| self.knows(peer)) {
            return Word::Nothing;
        }
        let single = |name: &str| {
            let mut values = headers.get_all(name).iter();
            let first = values.next()?.to_str().ok()?.trim();
            (values.next().is_none() && !first.is_empty() && first.len() <= 256)
                .then(|| first.to_owned())
        };
        let proven =
            single(HEADER_PROOF).is_some_and(|proof| constant_time_eq(&proof, &self.secret));
        match single(HEADER_USER) {
            Some(name) if proven => Word::Vouched(Vouched {
                form_key: format!("{}|{name}", self.secret),
                operator: single(HEADER_GROUPS)
                    .is_some_and(|groups| groups.split(',').any(|g| g.trim() == "operator")),
                name,
            }),
            _ => Word::Refused,
        }
    }
}

enum Word {
    Nothing,
    Refused,
    Vouched(Vouched),
}

/// A person paapeOS vouched for in this request.
#[derive(Clone)]
pub struct Vouched {
    pub name: String,
    pub operator: bool,
    form_key: String,
}

/// How the web interface stands in its installation.
#[derive(Debug, Clone, Default)]
pub struct WebConfig {
    /// Off by default: without it no identity header is ever read.
    pub trust: Option<ProxyTrust>,
    /// Where paapeOS is opened, for the way back and for signing out.
    pub paapeos_url: Option<String>,
}

/// Reads the identity headers once, before any page.
pub(crate) async fn vouch(
    State(web): State<Arc<WebConfig>>,
    mut request: Request,
    next: Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    if let Some(trust) = &web.trust {
        match trust.read(peer, request.headers()) {
            Word::Nothing => {}
            Word::Refused => {
                return (
                    StatusCode::FORBIDDEN,
                    "Pedido recusado: o proxy não provou quem ele é. Confira o segredo configurado no proxy e no PaapeShopper.",
                )
                    .into_response()
            }
            Word::Vouched(person) => {
                request.extensions_mut().insert(person);
            }
        }
    }
    request.extensions_mut().insert(web);
    next.run(request).await
}

/// The parts of a request that say who asks and where they were going.
pub struct Caller {
    pub headers: HeaderMap,
    pub uri: Uri,
    pub vouched: Option<Vouched>,
    pub web: Arc<WebConfig>,
}

impl<S: Send + Sync> FromRequestParts<S> for Caller {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self {
            headers: parts.headers.clone(),
            uri: parts.uri.clone(),
            vouched: parts.extensions.get::<Vouched>().cloned(),
            web: parts.extensions.get().cloned().unwrap_or_default(),
        })
    }
}

impl Caller {
    /// The page a script asks for is only the part that changes.
    pub fn wants_part(&self) -> bool {
        self.headers.contains_key("x-part")
    }

    /// What the script says its page already shows of a search. Only a page
    /// that refreshes itself says so.
    pub fn seen(&self) -> Option<&str> {
        self.headers.get("x-seen")?.to_str().ok()
    }

    /// A browser that prepares a page before anyone opened it.
    pub fn is_ahead(&self) -> bool {
        self.headers
            .get("sec-purpose")
            .is_some_and(|purpose| purpose.as_bytes().starts_with(b"prefetch"))
    }

    /// Where paapeOS says who the person is, a session opened with a token may
    /// be of a program that holds it: no device works for it.
    pub fn asker(&self) -> Asker {
        if self.web.trust.is_some() && self.vouched.is_none() {
            Asker::Program
        } else {
            Asker::Person
        }
    }

    pub fn cookie(&self, name: &str) -> Option<String> {
        cookie_token(&self.headers, name)
    }
}

/// The person of this request and the key its forms are signed with.
pub(crate) async fn session(engine: &Arc<Engine>, caller: &Caller) -> Option<(Principal, String)> {
    if let Some(person) = &caller.vouched {
        let person_id = engine.paapeos_profile(&person.name).await.ok()?;
        let scopes = Scope::ALL
            .into_iter()
            .filter(|scope| *scope != Scope::AdminSources || person.operator)
            .collect();
        return Some((
            Principal {
                person_id,
                scopes,
                token_id: None,
            },
            person.form_key.clone(),
        ));
    }
    let token = caller.cookie(SESSION_COOKIE)?;
    match engine.authenticate_session(&token).await {
        Ok(Some(principal)) => Some((principal, token)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "a-secret-of-the-proxy-0123456789-abc";

    #[test]
    fn a_proxy_is_named_by_address_and_by_a_long_secret() {
        assert!(ProxyTrust::new("192.0.2.10, 198.51.100.0/24", SECRET).is_ok());
        assert!(ProxyTrust::new("", SECRET).is_err());
        assert!(ProxyTrust::new("proxy.example.org", SECRET).is_err());
        assert!(ProxyTrust::new("0.0.0.0/0", SECRET).is_err());
        assert!(ProxyTrust::new("192.0.2.10", "short").is_err());
        let trust = ProxyTrust::new("192.0.2.10", SECRET).unwrap();
        assert!(!format!("{trust:?}").contains(SECRET));
        assert!(trust.knows("::ffff:192.0.2.10".parse().unwrap()));
        assert!(!trust.knows("192.0.2.11".parse().unwrap()));
    }

    #[test]
    fn two_names_or_two_proofs_in_one_request_are_refused() {
        let trust = ProxyTrust::new("192.0.2.10", SECRET).unwrap();
        let peer = Some("192.0.2.10".parse().unwrap());
        let mut headers = HeaderMap::new();
        headers.append(HEADER_USER, "ana".parse().unwrap());
        headers.append(HEADER_PROOF, SECRET.parse().unwrap());
        assert!(matches!(trust.read(peer, &headers), Word::Vouched(_)));
        headers.append(HEADER_USER, "bia".parse().unwrap());
        assert!(matches!(trust.read(peer, &headers), Word::Refused));
    }
}
