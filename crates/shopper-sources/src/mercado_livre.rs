//! Mercado Livre through its official API, with the paths its documentation
//! gives today (read on 2026-12-30): OAuth 2 with PKCE, `/products/search`,
//! `/products/{id}` with the offer that leads the product page
//! (`buy_box_winner`) and `/users/bulk` for the public name of the sellers.
//!
//! The open search of listings (`/sites/MLB/search?q=`) answers 403 and is
//! documented only for the listings of one seller, so it is not used. Whether
//! any of this may be used at all is not decided here: see ADR 0011.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{stream, StreamExt};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use shopper_domain::official::{
    AppCredentials, Grant, ListingQuestion, ListingQuestionPage, OfficialApi, READ_ONLY_SCOPES,
};
use shopper_domain::source::{SourcePage, SourceQuery};
use shopper_domain::{
    parse_localized, Availability, Condition, Currency, ErrorCode, ListingDraft, Money, PriceKind,
    Seller, Shipping, SourceError, SourceId, ValidatedUrl,
};
use time::OffsetDateTime;
use tokio::time::Instant;
use url::Url;

use crate::policy::{SourceGate, MAX_RETRY_AFTER_SECONDS};
use crate::robots::USER_AGENT;
use crate::transport::GuardedResolver;

pub const SOURCE: &str = "mercado-livre";
const API: &str = "https://api.mercadolibre.com";
const AUTHORIZE: &str = "https://auth.mercadolivre.com.br/authorization";
const SITE: &str = "MLB";
/// Products opened for one search; each one is a call.
const PRODUCTS_PER_SEARCH: usize = 10;
const CALLS_AT_ONCE: u16 = 2;
const CALL_INTERVAL_MS: u64 = 150;
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY_BYTES: usize = 3_000_000;
/// How long the store is left alone after a 429 that names no time.
const PAUSE_WITHOUT_RETRY_AFTER: u64 = 60;
const EXTRACTOR: &str = "mercado-livre-api@1";

/// One call to the API. Debug never prints a token or a form.
#[derive(Clone)]
pub enum ApiCall {
    Get {
        path: String,
        access_token: String,
    },
    Form {
        path: String,
        fields: Vec<(&'static str, String)>,
    },
}

impl std::fmt::Debug for ApiCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Get { path, .. } => write!(f, "GET {path}"),
            Self::Form { path, .. } => write!(f, "POST {path}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ApiAnswer {
    pub status: u16,
    pub retry_after_seconds: Option<u64>,
    pub body: String,
}

/// How a call reaches the API; tests answer it with what was recorded.
#[async_trait]
pub trait ApiTransport: Send + Sync {
    async fn send(&self, call: ApiCall) -> Result<ApiAnswer, SourceError>;
}

struct HttpApi {
    client: reqwest::Client,
}

#[async_trait]
impl ApiTransport for HttpApi {
    async fn send(&self, call: ApiCall) -> Result<ApiAnswer, SourceError> {
        let request = match call {
            ApiCall::Get { path, access_token } => self
                .client
                .get(format!("{API}{path}"))
                .bearer_auth(access_token),
            ApiCall::Form { path, fields } => {
                self.client.post(format!("{API}{path}")).form(&fields)
            }
        };
        let response = request
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| unreachable_api(&error))?;
        let status = response.status().as_u16();
        let retry_after_seconds = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse().ok());
        let mut body = Vec::new();
        let mut chunks = response.bytes_stream();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|error| unreachable_api(&error))?;
            if body.len() + chunk.len() > MAX_BODY_BYTES {
                return Err(SourceError::new(
                    ErrorCode::InvalidPayload,
                    "the API answered with more than the allowed size",
                ));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(ApiAnswer {
            status,
            retry_after_seconds,
            body: String::from_utf8_lossy(&body).into_owned(),
        })
    }
}

fn unreachable_api(error: &reqwest::Error) -> SourceError {
    if error.is_timeout() {
        SourceError::new(ErrorCode::UpstreamTimeout, "the API did not answer in time")
    } else {
        SourceError::new(ErrorCode::UpstreamUnavailable, "the API was not reached")
    }
}

/// Answers written down before, by method and path. A path nobody recorded
/// is a mistake of the test, not an empty answer.
#[derive(Default)]
pub struct RecordedApi {
    answers: Mutex<HashMap<String, ApiAnswer>>,
    calls: Mutex<Vec<String>>,
}

impl RecordedApi {
    pub fn answer(&self, call: &str, status: u16, body: impl Into<String>) {
        self.answers.lock().expect("recorded answers").insert(
            call.to_owned(),
            ApiAnswer {
                status,
                retry_after_seconds: None,
                body: body.into(),
            },
        );
    }

    pub fn answer_later(&self, call: &str, seconds: Option<u64>) {
        self.answers.lock().expect("recorded answers").insert(
            call.to_owned(),
            ApiAnswer {
                status: 429,
                retry_after_seconds: seconds,
                body: "{}".into(),
            },
        );
    }

    /// Every call so far; a form is followed by its fields.
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("recorded calls").clone()
    }
}

#[async_trait]
impl ApiTransport for RecordedApi {
    async fn send(&self, call: ApiCall) -> Result<ApiAnswer, SourceError> {
        let name = format!("{call:?}");
        let written = match &call {
            ApiCall::Get { access_token, .. } => format!("{name} [{access_token}]"),
            ApiCall::Form { fields, .. } => {
                let fields: Vec<String> = fields
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect();
                format!("{name} [{}]", fields.join("&"))
            }
        };
        self.calls.lock().expect("recorded calls").push(written);
        self.answers
            .lock()
            .expect("recorded answers")
            .get(&name)
            .cloned()
            .ok_or_else(|| {
                SourceError::new(
                    ErrorCode::InternalError,
                    format!("no recorded answer for {name}"),
                )
            })
    }
}

pub struct MercadoLivre {
    id: SourceId,
    transport: Arc<dyn ApiTransport>,
    gate: SourceGate,
    /// Until when the API asked to be left alone.
    paused_until: Mutex<Option<Instant>>,
}

impl std::fmt::Debug for MercadoLivre {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MercadoLivre").finish_non_exhaustive()
    }
}

impl MercadoLivre {
    pub fn new() -> Result<Self, SourceError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(GuardedResolver))
            .user_agent(USER_AGENT)
            .timeout(CALL_TIMEOUT)
            .build()
            .map_err(|_| {
                SourceError::new(ErrorCode::InternalError, "HTTP client could not be built")
            })?;
        Ok(Self::over(Arc::new(HttpApi { client }), CALL_INTERVAL_MS))
    }

    /// The same reader over recorded answers, without the pause between calls.
    pub fn recorded(answers: Arc<RecordedApi>) -> Self {
        Self::over(answers, 0)
    }

    fn over(transport: Arc<dyn ApiTransport>, interval_ms: u64) -> Self {
        Self {
            id: SourceId::parse(SOURCE).expect("valid source id"),
            transport,
            gate: SourceGate::new(CALLS_AT_ONCE, interval_ms),
            paused_until: Mutex::new(None),
        }
    }

    fn pause(&self, seconds: u64) {
        let until = Instant::now() + Duration::from_secs(seconds);
        *self.paused_until.lock().expect("pause") = Some(until);
    }

    fn check_pause(&self) -> Result<(), SourceError> {
        let until = *self.paused_until.lock().expect("pause");
        match until.map(|until| until.saturating_duration_since(Instant::now())) {
            Some(left) if !left.is_zero() => Err(SourceError::new(
                ErrorCode::RateLimited,
                "the API asked for a pause; no call is made until it ends",
            )
            .retry_after(left.as_secs().max(1))),
            _ => Ok(()),
        }
    }

    async fn send(&self, call: ApiCall) -> Result<ApiAnswer, SourceError> {
        let _turn = self.gate.acquire().await;
        self.check_pause()?;
        let answer = self.transport.send(call).await?;
        if answer.status == 429 {
            let seconds = answer
                .retry_after_seconds
                .unwrap_or(PAUSE_WITHOUT_RETRY_AFTER)
                .clamp(1, MAX_RETRY_AFTER_SECONDS);
            self.pause(seconds);
            return Err(SourceError::new(
                ErrorCode::RateLimited,
                "the API limited the calls of this application",
            )
            .retry_after(seconds));
        }
        Ok(answer)
    }

    async fn read<T: DeserializeOwned>(
        &self,
        path: String,
        access_token: &str,
    ) -> Result<T, SourceError> {
        let answer = self
            .send(ApiCall::Get {
                path,
                access_token: access_token.to_owned(),
            })
            .await?;
        let refused = match answer.status {
            200..=299 => {
                return serde_json::from_str(&answer.body).map_err(|_| {
                    SourceError::new(
                        ErrorCode::InvalidPayload,
                        "the API answered with something else than documented",
                    )
                })
            }
            401 => SourceError::new(ErrorCode::AuthExpired, "the connection is no longer valid"),
            403 => SourceError::new(
                ErrorCode::PolicyBlocked,
                "the API refused this application or this path",
            ),
            404 => SourceError::new(ErrorCode::NotFoundConfirmed, "the product does not exist"),
            500..=599 => SourceError::new(ErrorCode::UpstreamUnavailable, "the API failed"),
            _ => SourceError::new(ErrorCode::InvalidPayload, "the API refused the request"),
        };
        Err(refused)
    }

    async fn token(
        &self,
        fields: Vec<(&'static str, String)>,
        now: OffsetDateTime,
    ) -> Result<Grant, SourceError> {
        #[derive(Deserialize)]
        struct Issued {
            access_token: String,
            refresh_token: Option<String>,
            expires_in: i64,
        }
        #[derive(Deserialize, Default)]
        struct Refused {
            #[serde(default)]
            error: String,
        }
        let answer = self
            .send(ApiCall::Form {
                path: "/oauth/token".into(),
                fields,
            })
            .await?;
        if (200..300).contains(&answer.status) {
            let issued: Issued = serde_json::from_str(&answer.body)
                .ok()
                .filter(|issued: &Issued| !issued.access_token.is_empty() && issued.expires_in > 0)
                .ok_or_else(|| {
                    SourceError::new(
                        ErrorCode::InvalidPayload,
                        "the API issued no usable connection",
                    )
                })?;
            return Ok(Grant {
                access_token: issued.access_token,
                refresh_token: issued.refresh_token.filter(|token| !token.is_empty()),
                expires_at: now + time::Duration::seconds(issued.expires_in),
            });
        }
        // Only the documented word of the error is read; the rest of the
        // answer may repeat what was sent.
        let refused: Refused = serde_json::from_str(&answer.body).unwrap_or_default();
        Err(match refused.error.as_str() {
            "invalid_grant" => SourceError::new(
                ErrorCode::AuthExpired,
                "the authorization expired, was used or was taken back",
            ),
            "invalid_client" | "unauthorized_client" | "unauthorized_application" => {
                SourceError::new(
                    ErrorCode::PolicyBlocked,
                    "the API does not accept this application",
                )
            }
            _ if answer.status >= 500 => {
                SourceError::new(ErrorCode::UpstreamUnavailable, "the API failed")
            }
            _ => SourceError::new(
                ErrorCode::InvalidPayload,
                "the API refused to issue a connection",
            ),
        })
    }

    async fn product(&self, id: &str, access_token: &str) -> Result<Product, SourceError> {
        self.read(format!("/products/{id}"), access_token).await
    }

    /// Public names of the sellers. A name that does not come stays unknown.
    async fn seller_names(&self, ids: &[u64], access_token: &str) -> BTreeMap<u64, String> {
        #[derive(Deserialize)]
        struct Entry {
            body: Option<User>,
        }
        #[derive(Deserialize)]
        struct User {
            id: u64,
            nickname: Option<String>,
        }
        if ids.is_empty() {
            return BTreeMap::new();
        }
        let ids: Vec<String> = ids.iter().map(u64::to_string).collect();
        let path = format!(
            "/users/bulk?ids={}&attributes=body.id,body.nickname",
            ids.join(",")
        );
        self.read::<Vec<Entry>>(path, access_token)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|entry| entry.body)
            .filter_map(|user| Some((user.id, user.nickname?)))
            .collect()
    }
}

fn valid_product_id(id: &str) -> bool {
    id.strip_prefix(SITE).is_some_and(|digits| {
        (1..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

#[derive(Deserialize)]
struct Found {
    #[serde(default)]
    paging: Paging,
    results: Vec<FoundProduct>,
}

#[derive(Deserialize, Default)]
struct Paging {
    total: Option<u32>,
}

#[derive(Deserialize)]
struct FoundProduct {
    id: String,
}

#[derive(Deserialize)]
struct Product {
    id: String,
    name: String,
    permalink: Option<String>,
    #[serde(default)]
    pictures: Vec<Picture>,
    buy_box_winner: Option<Leading>,
}

#[derive(Deserialize)]
struct Picture {
    url: Option<String>,
}

/// The offer that leads the page of a product.
#[derive(Deserialize)]
struct Leading {
    price: Option<serde_json::Number>,
    original_price: Option<serde_json::Number>,
    currency_id: Option<String>,
    condition: Option<String>,
    seller_id: Option<u64>,
    shipping: Option<Delivery>,
}

#[derive(Deserialize)]
struct Delivery {
    free_shipping: Option<bool>,
}

/// A link or a picture is kept only when it is of the store itself.
fn of_store(url: &str, domain: &str) -> Option<ValidatedUrl> {
    let url = ValidatedUrl::parse(url).ok()?;
    let host = url.host()?;
    let own = host == domain || host.ends_with(&format!(".{domain}"));
    (own && url.scheme() == "https").then_some(url)
}

fn amount(number: Option<&serde_json::Number>, currency: Option<&str>) -> Option<Money> {
    let currency = Currency::parse(currency?).ok()?;
    parse_localized(&number?.to_string(), "en-US", &currency).ok()
}

impl Product {
    fn seller_id(&self) -> Option<u64> {
        self.buy_box_winner.as_ref()?.seller_id
    }

    fn draft(self, names: &BTreeMap<u64, String>) -> Result<ListingDraft, SourceError> {
        let invalid = || {
            SourceError::new(
                ErrorCode::InvalidListing,
                "the API described a product without an address of the store",
            )
        };
        if !valid_product_id(&self.id) {
            return Err(invalid());
        }
        let url = self
            .permalink
            .as_deref()
            .and_then(|link| of_store(link, "mercadolivre.com.br"))
            .or_else(|| {
                ValidatedUrl::parse(&format!("https://www.mercadolivre.com.br/p/{}", self.id)).ok()
            })
            .ok_or_else(invalid)?;
        let mut pictures = self
            .pictures
            .iter()
            .filter_map(|picture| of_store(picture.url.as_deref()?, "mlstatic.com"));
        let image_url = pictures.next();
        let gallery = pictures.collect();
        let leading = self.buy_box_winner;
        let currency = leading
            .as_ref()
            .and_then(|offer| offer.currency_id.as_deref());
        let price = leading
            .as_ref()
            .and_then(|offer| amount(offer.price.as_ref(), currency));
        let previous_price = leading
            .as_ref()
            .and_then(|offer| amount(offer.original_price.as_ref(), currency))
            .filter(|before| {
                price.as_ref().is_some_and(|price| {
                    before.compare_same_currency(price) == Some(std::cmp::Ordering::Greater)
                })
            });
        let condition_raw = leading.as_ref().and_then(|offer| offer.condition.clone());
        let seller_id = leading.as_ref().and_then(|offer| offer.seller_id);
        let free = leading
            .as_ref()
            .and_then(|offer| offer.shipping.as_ref()?.free_shipping);
        ListingDraft {
            native_id: self.id,
            title: self.name,
            url,
            price_kind: if price.is_some() {
                PriceKind::Fixed
            } else {
                PriceKind::Unknown
            },
            previous_price,
            shipping: free.and_then(|free| {
                Shipping::from_raw_label(if free {
                    "Frete grátis"
                } else {
                    "Frete calculado na loja"
                })
            }),
            installments: None,
            condition: condition_raw
                .as_deref()
                .map(Condition::from_raw_label)
                .unwrap_or_default(),
            condition_raw,
            availability: if price.is_some() {
                Availability::Available
            } else {
                Availability::Unknown
            },
            price,
            availability_raw: None,
            description: None,
            image_url,
            gallery,
            seller: seller_id.map(|id| Seller {
                name: names.get(&id).cloned(),
                public_id: Some(id.to_string()),
            }),
            location: None,
            category: None,
            gtin: None,
            published_at: None,
            attributes: BTreeMap::new(),
            variant_key: None,
            provenance: Vec::new(),
        }
        .validated()
    }
}

#[async_trait]
impl OfficialApi for MercadoLivre {
    fn source_id(&self) -> &SourceId {
        &self.id
    }

    fn authorize_url(&self, app: &AppCredentials, state: &str, challenge: &str) -> String {
        Url::parse_with_params(
            AUTHORIZE,
            [
                ("response_type", "code"),
                ("client_id", &app.client_id),
                ("redirect_uri", &app.redirect_uri),
                ("scope", READ_ONLY_SCOPES),
                ("state", state),
                ("code_challenge", challenge),
                ("code_challenge_method", "S256"),
            ],
        )
        .expect("valid authorization address")
        .as_str()
        // The documentation writes the space between scopes as %20.
        .replace('+', "%20")
    }

    async fn exchange(
        &self,
        app: &AppCredentials,
        code: &str,
        verifier: &str,
        now: OffsetDateTime,
    ) -> Result<Grant, SourceError> {
        self.token(
            vec![
                ("grant_type", "authorization_code".into()),
                ("client_id", app.client_id.clone()),
                ("client_secret", app.client_secret.clone()),
                ("code", code.to_owned()),
                ("redirect_uri", app.redirect_uri.clone()),
                ("code_verifier", verifier.to_owned()),
            ],
            now,
        )
        .await
    }

    async fn renew(
        &self,
        app: &AppCredentials,
        refresh_token: &str,
        now: OffsetDateTime,
    ) -> Result<Grant, SourceError> {
        self.token(
            vec![
                ("grant_type", "refresh_token".into()),
                ("client_id", app.client_id.clone()),
                ("client_secret", app.client_secret.clone()),
                ("refresh_token", refresh_token.to_owned()),
            ],
            now,
        )
        .await
    }

    async fn listing_questions(
        &self,
        access_token: &str,
        item_id: &str,
        offset: u32,
        limit: u8,
    ) -> Result<ListingQuestionPage, SourceError> {
        if !valid_product_id(item_id) {
            return Err(SourceError::new(
                ErrorCode::UnsupportedOperation,
                "this listing did not come from the official API",
            ));
        }
        if !(1..=50).contains(&limit) {
            return Err(SourceError::new(
                ErrorCode::InvalidRequest,
                "the question limit must be between 1 and 50",
            ));
        }
        #[derive(Deserialize)]
        struct Page {
            total: u64,
            questions: Vec<Entry>,
        }
        #[derive(Deserialize)]
        struct Entry {
            id: u64,
            item_id: String,
            date_created: String,
            status: String,
            #[serde(default)]
            text: Option<String>,
            #[serde(default)]
            answer: Option<Answer>,
        }
        #[derive(Deserialize)]
        struct Answer {
            #[serde(default)]
            text: Option<String>,
            #[serde(default)]
            date_created: Option<String>,
        }
        let path =
            format!("/questions/search?item={item_id}&api_version=4&offset={offset}&limit={limit}");
        let page: Page = self.read(path, access_token).await?;
        if page.questions.len() > usize::from(limit)
            || page
                .questions
                .iter()
                .any(|question| question.item_id.as_str() != item_id)
        {
            return Err(SourceError::new(
                ErrorCode::InvalidPayload,
                "the API answered with questions of another listing or more than asked",
            ));
        }
        let consumed = page.questions.len() as u64;
        let next = u64::from(offset).saturating_add(consumed);
        let next_cursor = (consumed > 0 && next < page.total).then(|| next.to_string());
        let questions = page
            .questions
            .into_iter()
            .map(|question| {
                let (answer, answer_date) = match question.answer {
                    Some(answer) => (
                        answer.text.filter(|text| !text.trim().is_empty()),
                        answer.date_created,
                    ),
                    None => (None, None),
                };
                ListingQuestion {
                    id: question.id,
                    item_id: question.item_id,
                    date_created: question.date_created,
                    status: question.status,
                    text: question.text.filter(|text| !text.trim().is_empty()),
                    answer,
                    answer_date,
                }
            })
            .collect();
        Ok(ListingQuestionPage {
            total: page.total,
            offset,
            next_cursor,
            third_party_text: true,
            questions,
        })
    }

    async fn search(
        &self,
        access_token: &str,
        query: &SourceQuery,
    ) -> Result<SourcePage, SourceError> {
        let limit = usize::from(query.limit).clamp(1, PRODUCTS_PER_SEARCH);
        let words = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("status", "active")
            .append_pair("site_id", SITE)
            .append_pair("q", &query.text)
            .append_pair("limit", &limit.to_string())
            .finish();
        let found: Found = self
            .read(format!("/products/search?{words}"), access_token)
            .await?;
        let nothing = found.results.is_empty();
        let ids: Vec<String> = found
            .results
            .into_iter()
            .map(|product| product.id)
            .filter(|id| valid_product_id(id))
            .take(limit)
            .collect();
        if ids.is_empty() && !nothing {
            return Err(SourceError::new(
                ErrorCode::InvalidPayload,
                "the API listed no product of this country",
            ));
        }
        let answers: Vec<Result<Product, SourceError>> = stream::iter(ids)
            .map(|id| async move { self.product(&id, access_token).await })
            .buffered(usize::from(CALLS_AT_ONCE))
            .collect()
            .await;
        let mut products = Vec::new();
        let mut rejected = 0;
        let mut failure = None;
        for answer in answers {
            match answer {
                Ok(product) => products.push(product),
                Err(error) => {
                    rejected += 1;
                    failure.get_or_insert(error);
                }
            }
        }
        // A failure is never told as an empty shop.
        if let Some(error) = failure.filter(|_| products.is_empty()) {
            return Err(error);
        }
        let mut sellers: Vec<u64> = products.iter().filter_map(Product::seller_id).collect();
        sellers.sort_unstable();
        sellers.dedup();
        let names = self.seller_names(&sellers, access_token).await;
        let mut listings = Vec::new();
        for product in products {
            match product.draft(&names) {
                Ok(draft) => listings.push(draft),
                Err(_) => rejected += 1,
            }
        }
        Ok(SourcePage {
            listings,
            next_page: None,
            valid_empty: nothing,
            total_reported: found.paging.total,
            extractor_version: EXTRACTOR.into(),
            rejected,
        })
    }

    async fn get_listing(
        &self,
        access_token: &str,
        native_id: &str,
    ) -> Result<ListingDraft, SourceError> {
        if !valid_product_id(native_id) {
            return Err(SourceError::new(
                ErrorCode::UnsupportedOperation,
                "this listing did not come from the official API",
            ));
        }
        let product = self.product(native_id, access_token).await?;
        if product.id != native_id {
            return Err(SourceError::new(
                ErrorCode::InvalidPayload,
                "the API described another product than the one asked for",
            ));
        }
        let sellers: Vec<u64> = product.seller_id().into_iter().collect();
        let names = self.seller_names(&sellers, access_token).await;
        product.draft(&names)
    }
}
