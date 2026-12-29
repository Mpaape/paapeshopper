//! Mercado Livre product identity, validation and price normalization.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use shopper_domain::source::SourcePage;
use shopper_domain::{
    Currency, ErrorCode, ListingDraft, Money, PriceKind, SourceError, ValidatedUrl,
};

pub(super) const SOURCE: &str = "mercado-livre";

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

pub(super) async fn decode(response: reqwest::Response) -> Result<SourcePage, SourceError> {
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
