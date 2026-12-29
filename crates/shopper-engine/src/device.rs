//! A single authorized Android profile. Credentials never leave the device.
use reqwest::Client;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use shopper_domain::source::SourcePage;
use shopper_domain::{
    Currency, ErrorCode, ListingDraft, Money, PersonId, PriceKind, SourceError, ValidatedUrl,
};

pub(crate) struct Device {
    owner: PersonId,
    endpoint: String,
    token: String,
    client: Client,
}

#[derive(Deserialize)]
struct Product {
    title: String,
    price_minor: Option<i64>,
    url: String,
}

#[derive(Deserialize)]
struct Results {
    listings: Vec<Product>,
}

impl Device {
    pub(crate) fn configured() -> Option<Self> {
        let owner = PersonId::parse(std::env::var("SHOPPER_DEVICE_PERSON").ok()?).ok()?;
        let endpoint = std::env::var("SHOPPER_DEVICE_URL").ok()?;
        let url = reqwest::Url::parse(&endpoint).ok()?;
        if !matches!(url.scheme(), "https" | "http")
            || (url.scheme() == "http" && url.host_str() != Some("127.0.0.1"))
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let token = std::env::var("SHOPPER_DEVICE_TOKEN").ok()?;
        if token.len() < 32 {
            return None;
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(90))
            .build()
            .ok()?;
        Some(Self {
            owner,
            endpoint,
            token,
            client,
        })
    }

    pub(crate) fn permits(&self, person: &PersonId, source: &str) -> bool {
        &self.owner == person && source == "mercado-livre"
    }

    pub(crate) async fn reachable(&self) -> bool {
        let response = self
            .client
            .get(format!("{}/health", self.endpoint.trim_end_matches('/')))
            .bearer_auth(&self.token)
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await;
        match response {
            Ok(response) if response.status().is_success() => response
                .json::<serde_json::Value>()
                .await
                .is_ok_and(|value| value["status"] == "ok"),
            _ => false,
        }
    }

    pub(crate) async fn search(&self, query: &str) -> Result<SourcePage, SourceError> {
        let response = self
            .client
            .post(format!(
                "{}/marketplace/search",
                self.endpoint.trim_end_matches('/')
            ))
            .bearer_auth(&self.token)
            .json(&serde_json::json!({"source":"mercado-livre","query":query}))
            .send()
            .await
            .map_err(|e| {
                SourceError::new(
                    if e.is_timeout() {
                        ErrorCode::UpstreamTimeout
                    } else {
                        ErrorCode::UpstreamUnavailable
                    },
                    "Android indisponível. Confira a conexão do aparelho.",
                )
            })?;
        if !response.status().is_success() {
            let error = response
                .json::<serde_json::Value>()
                .await
                .unwrap_or_default();
            return Err(match error["error"].as_str() {
                Some("auth_required") => SourceError::new(
                    ErrorCode::AuthRequired,
                    "Entre no Mercado Livre pelo Android.",
                ),
                Some("invalid_query") => SourceError::new(
                    ErrorCode::InvalidRequest,
                    "Use até 100 caracteres sem acentos na busca pelo Android.",
                ),
                _ => SourceError::new(
                    ErrorCode::UpstreamUnavailable,
                    "O Android não conseguiu ler o anúncio. Tente novamente.",
                ),
            });
        }
        let results = response.json::<Results>().await.map_err(|_| invalid())?;
        if results.listings.is_empty() || results.listings.len() > 10 {
            return Err(invalid());
        }
        let listings = results
            .listings
            .into_iter()
            .map(Product::draft)
            .collect::<Result<_, _>>()?;
        Ok(SourcePage {
            listings,
            next_page: None,
            valid_empty: false,
            total_reported: None,
            extractor_version: "mercado-livre-android@1".into(),
            rejected: 0,
        })
    }
}

fn invalid() -> SourceError {
    SourceError::new(
        ErrorCode::InvalidPayload,
        "O Android devolveu um anúncio inválido.",
    )
}

impl Product {
    fn draft(self) -> Result<ListingDraft, SourceError> {
        let url = ValidatedUrl::parse(&self.url).map_err(|_| invalid())?;
        if url.scheme() != "https" || url.host().as_deref() != Some("meli.la") {
            return Err(invalid());
        }
        let price = self
            .price_minor
            .map(|amount| Money::new(Currency::parse("BRL").expect("BRL"), amount))
            .transpose()
            .map_err(|_| invalid())?;
        let native_id = format!("{:x}", Sha256::digest(url.as_str().as_bytes()));
        serde_json::from_value::<ListingDraft>(serde_json::json!({
            "native_id":native_id, "title":self.title, "url":url, "price":price,
            "price_kind": if price.is_some() {PriceKind::Fixed} else {PriceKind::Unknown}
        }))
        .map_err(|_| invalid())?
        .validated()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_profile_is_bound_to_one_person_and_marketplace() {
        let device = Device {
            owner: PersonId::parse("ana").unwrap(),
            endpoint: "http://127.0.0.1:8790".into(),
            token: String::new(),
            client: Client::new(),
        };
        assert!(device.permits(&device.owner, "mercado-livre"));
        assert!(!device.permits(&PersonId::parse("bia").unwrap(), "mercado-livre"));
        assert!(!device.permits(&device.owner, "olx"));
    }

    #[test]
    fn product_preserves_cents_and_rejects_foreign_links() {
        let product = |url: &str| Product {
            title: "Disco".into(),
            price_minor: Some(102678),
            url: url.into(),
        };
        let draft = product("https://meli.la/example").draft().unwrap();
        assert_eq!(draft.price.unwrap().minor_units(), 102678);
        assert!(product("https://meli.la.example.org/").draft().is_err());
        assert!(product("http://meli.la/example").draft().is_err());
    }
}
