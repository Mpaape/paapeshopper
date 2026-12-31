//! Listings, observations, offers and the semantics of their fields
//! (PRD section 8.2). Nothing here guesses: unknown is a value of its own.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::error::{ErrorCode, SourceError};
use crate::ids::{ListingId, ObservationId, OfferId, SourceId};
use crate::money::{Currency, Installments, Money};
use crate::normalize::sanitize_text;
use crate::validated_url::ValidatedUrl;

pub const MAX_TITLE_CHARS: usize = 512;
pub const MAX_DESCRIPTION_CHARS: usize = 20_000;
pub const MAX_ATTRIBUTE_CHARS: usize = 512;
pub const MAX_GALLERY_IMAGES: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    New,
    Used,
    Refurbished,
    ForParts,
    #[default]
    Unknown,
}

impl Condition {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Used => "used",
            Self::Refurbished => "refurbished",
            Self::ForParts => "for_parts",
            Self::Unknown => "unknown",
        }
    }

    /// Deterministic mapping from the label an origin prints. Anything not
    /// listed stays unknown; no inference from free text.
    pub fn from_raw_label(raw: &str) -> Self {
        let key = crate::normalize::matching_key(raw);
        match key.as_str() {
            "novo" | "new" | "lacrado" | "na caixa" => Self::New,
            "usado" | "used" | "seminovo" | "semi novo" | "segunda mao" => Self::Used,
            "recondicionado" | "refurbished" | "revisado" | "restaurado" => Self::Refurbished,
            "para pecas"
            | "para retirada de pecas"
            | "defeito"
            | "defeituoso"
            | "for parts"
            | "for parts or not working" => Self::ForParts,
            _ => Self::Unknown,
        }
    }

    pub fn parse_canonical(value: &str) -> Option<Self> {
        match value {
            "new" => Some(Self::New),
            "used" => Some(Self::Used),
            "refurbished" => Some(Self::Refurbished),
            "for_parts" => Some(Self::ForParts),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Available,
    OutOfStock,
    Removed,
    Sold,
    Expired,
    #[default]
    Unknown,
}

impl Availability {
    /// No longer to be had in the store.
    pub fn is_gone(self) -> bool {
        !matches!(self, Self::Available | Self::Unknown)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::OutOfStock => "out_of_stock",
            Self::Removed => "removed",
            Self::Sold => "sold",
            Self::Expired => "expired",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse_canonical(value: &str) -> Option<Self> {
        match value {
            "available" => Some(Self::Available),
            "out_of_stock" => Some(Self::OutOfStock),
            "removed" => Some(Self::Removed),
            "sold" => Some(Self::Sold),
            "expired" => Some(Self::Expired),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    pub fn from_raw_label(raw: &str) -> Self {
        let key = crate::normalize::matching_key(raw);
        match key.as_str() {
            "disponivel"
            | "em estoque"
            | "available"
            | "in stock"
            | "instock"
            | "true"
            | "https://schema.org/instock"
            | "http://schema.org/instock"
            | "https://www.schema.org/instock" => Self::Available,
            "indisponivel"
            | "produto indisponivel"
            | "sem estoque"
            | "esgotado"
            | "unavailable"
            | "out of stock"
            | "outofstock"
            | "out_of_stock"
            | "false"
            | "https://schema.org/outofstock"
            | "http://schema.org/outofstock"
            | "https://www.schema.org/outofstock" => Self::OutOfStock,
            "removido" | "removed" => Self::Removed,
            "vendido" | "sold" => Self::Sold,
            "expirado" | "encerrado" | "expired" => Self::Expired,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PriceKind {
    Fixed,
    Pix,
    Card,
    From,
    Bid,
    Installment,
    Coupon,
    Negotiable,
    #[default]
    Unknown,
}

impl PriceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Pix => "pix",
            Self::Card => "card",
            Self::From => "from",
            Self::Bid => "bid",
            Self::Installment => "installment",
            Self::Coupon => "coupon",
            Self::Negotiable => "negotiable",
            Self::Unknown => "unknown",
        }
    }

    /// Only sale-like prices of the same currency are comparable as a plain
    /// price. Bid, installment, coupon and unknown are shown with their kind
    /// and never mixed silently with fixed prices (`AC-24`).
    pub fn is_comparable_sale_price(self) -> bool {
        matches!(self, Self::Fixed | Self::Pix | Self::Card | Self::From)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Seller {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Location {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postal_code: Option<String>,
}

impl Location {
    pub fn is_empty(&self) -> bool {
        self.city.is_none()
            && self.state.is_none()
            && self.country.is_none()
            && self.postal_code.is_none()
    }
}

/// What the origin prints about delivery. `free` is true only when it prints
/// one of the known labels for free delivery; every other text is kept as
/// stated and is never read as free.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shipping {
    pub free: bool,
    pub label: String,
}

impl Shipping {
    pub fn from_raw_label(raw: &str) -> Option<Self> {
        let label = sanitize_text(raw, 120);
        if label.is_empty() {
            return None;
        }
        let free = matches!(
            crate::normalize::matching_key(&label).as_str(),
            "frete gratis" | "entrega gratis" | "envio gratis" | "free shipping" | "free delivery"
        );
        Some(Self { free, label })
    }
}

/// Where a critical field came from: extraction method, extractor version,
/// structural path and a bounded sanitized raw fragment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldProvenance {
    pub field: String,
    pub method: String,
    pub extractor_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
}

/// Longest identifier an origin may give a listing. A shop that names a
/// product by its address writes long ones.
pub const MAX_NATIVE_ID_CHARS: usize = 255;

/// The number printed under the bars of a product (EAN or UPC), kept in 14
/// digits so one product has one number in every store. A number whose check
/// digit is wrong, or that a shop makes up for itself (it starts with 2), says
/// nothing about the product and is dropped.
pub fn product_code(raw: &str) -> Option<String> {
    let digits = raw.trim().trim_start_matches('0');
    if !(7..=14).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let code = format!("{digits:0>14}");
    if !gtin_validate::gtin14::check(&code) || code.starts_with("02") || code[..8] == *"00000000" {
        return None;
    }
    Some(code)
}

/// What a source adapter returns for one listing before the engine gives it
/// an internal identity. Already normalized by the adapter's extractor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingDraft {
    pub native_id: String,
    pub title: String,
    pub url: ValidatedUrl,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Money>,
    #[serde(default)]
    pub price_kind: PriceKind,
    /// The price before a reduction, only when the origin prints one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_price: Option<Money>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipping: Option<Shipping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installments: Option<Installments>,
    #[serde(default)]
    pub condition: Condition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_raw: Option<String>,
    #[serde(default)]
    pub availability: Availability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability_raw: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<ValidatedUrl>,
    /// Further photos of the same listing, in the origin's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gallery: Vec<ValidatedUrl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seller: Option<Seller>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_key: Option<String>,
    /// See [`product_code`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gtin: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provenance: Vec<FieldProvenance>,
}

impl ListingDraft {
    /// Validates identity, origin and title and sanitizes free text. An item
    /// without a native id, origin URL or title is rejected individually with
    /// `invalid_listing`; everything else is kept as the source stated it.
    pub fn validated(mut self) -> Result<Self, SourceError> {
        if self.native_id.trim().chars().count() > MAX_NATIVE_ID_CHARS {
            return Err(SourceError::new(
                ErrorCode::InvalidListing,
                "listing has a native id that is too long",
            ));
        }
        self.native_id = sanitize_text(&self.native_id, MAX_NATIVE_ID_CHARS);
        if self.native_id.is_empty() || self.native_id.chars().any(|c| c.is_whitespace()) {
            return Err(SourceError::new(
                ErrorCode::InvalidListing,
                "listing has no usable native id",
            ));
        }
        self.title = sanitize_text(&self.title, MAX_TITLE_CHARS);
        if self.title.is_empty() {
            return Err(SourceError::new(
                ErrorCode::InvalidListing,
                "listing has no title",
            ));
        }
        if let Some(description) = self.description.take() {
            let clean = sanitize_text(&description, MAX_DESCRIPTION_CHARS);
            self.description = (!clean.is_empty()).then_some(clean);
        }
        if let Some(condition_raw) = self.condition_raw.take() {
            let clean = sanitize_text(&condition_raw, 120);
            self.condition_raw = (!clean.is_empty()).then_some(clean);
        }
        if let Some(av_raw) = self.availability_raw.take() {
            let clean = sanitize_text(&av_raw, 120);
            self.availability_raw = (!clean.is_empty()).then_some(clean);
        }
        if let Some(category) = self.category.take() {
            let clean = sanitize_text(&category, 160);
            self.category = (!clean.is_empty()).then_some(clean);
        }
        if let Some(seller) = self.seller.take() {
            let name = seller
                .name
                .map(|n| sanitize_text(&n, 160))
                .filter(|n| !n.is_empty());
            let public_id = seller
                .public_id
                .map(|p| sanitize_text(&p, 160))
                .filter(|p| !p.is_empty());
            self.seller =
                (name.is_some() || public_id.is_some()).then_some(Seller { name, public_id });
        }
        if let Some(location) = self.location.take() {
            let clean = Location {
                city: location
                    .city
                    .map(|v| sanitize_text(&v, 120))
                    .filter(|v| !v.is_empty()),
                state: location
                    .state
                    .map(|v| sanitize_text(&v, 60))
                    .filter(|v| !v.is_empty()),
                country: location
                    .country
                    .map(|v| sanitize_text(&v, 60))
                    .filter(|v| !v.is_empty()),
                postal_code: location
                    .postal_code
                    .map(|v| sanitize_text(&v, 20))
                    .filter(|v| !v.is_empty()),
            };
            self.location = (!clean.is_empty()).then_some(clean);
        }
        let mut gallery: Vec<ValidatedUrl> = Vec::new();
        for image in std::mem::take(&mut self.gallery) {
            if gallery.len() < MAX_GALLERY_IMAGES && !gallery.contains(&image) {
                gallery.push(image);
            }
        }
        self.gallery = gallery;
        let attributes = std::mem::take(&mut self.attributes);
        self.attributes = attributes
            .into_iter()
            .filter_map(|(k, v)| {
                let key = sanitize_text(&k, 80);
                let value = sanitize_text(&v, MAX_ATTRIBUTE_CHARS);
                (!key.is_empty() && !value.is_empty()).then_some((key, value))
            })
            .collect();
        if let Some(variant) = self.variant_key.take() {
            let clean = sanitize_text(&variant, 160);
            self.variant_key = (!clean.is_empty()).then_some(clean);
        }
        self.gtin = self.gtin.as_deref().and_then(product_code);
        Ok(self)
    }
}

/// One observed state of a listing. Observed at is mandatory; published at is
/// whatever the origin stated, if anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingObservation {
    pub id: ObservationId,
    pub listing_id: ListingId,
    pub source_id: SourceId,
    pub observed_at: OffsetDateTime,
    pub title: String,
    pub url: ValidatedUrl,
    pub description: Option<String>,
    pub condition: Condition,
    pub condition_raw: Option<String>,
    pub availability: Availability,
    pub availability_raw: Option<String>,
    pub seller: Option<Seller>,
    pub location: Option<Location>,
    pub category: Option<String>,
    pub published_at: Option<OffsetDateTime>,
    pub attributes: BTreeMap<String, String>,
    pub variant_key: Option<String>,
    pub extractor_version: String,
    pub provenance: Vec<FieldProvenance>,
    pub stale: bool,
    pub last_success_at: Option<OffsetDateTime>,
    pub last_attempt_at: OffsetDateTime,
}

/// A price observed for a listing in a context. `price_kind` and currency
/// travel with it so incomparable values are never mixed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub id: OfferId,
    pub listing_id: ListingId,
    pub observation_id: Option<ObservationId>,
    pub variant_key: Option<String>,
    pub context: String,
    pub price_kind: PriceKind,
    pub currency: Currency,
    pub minor_units: i64,
    pub installments: Option<Installments>,
    pub coupon_conditions: Option<String>,
    pub observed_at: OffsetDateTime,
}

impl Offer {
    pub fn money(&self) -> Option<Money> {
        Money::new(self.currency.clone(), self.minor_units).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> ListingDraft {
        ListingDraft {
            native_id: " 42 ".into(),
            title: "  Console usado  ".into(),
            url: ValidatedUrl::parse("https://example.invalid/item/42").unwrap(),
            price: None,
            price_kind: PriceKind::Fixed,
            previous_price: None,
            shipping: None,
            installments: None,
            condition: Condition::Used,
            condition_raw: Some("Usado".into()),
            availability: Availability::Unknown,
            availability_raw: None,
            description: Some("  Descrição\u{0007} original ".into()),
            image_url: None,
            gallery: Vec::new(),
            seller: Some(Seller {
                name: Some("  ".into()),
                public_id: Some("seller-1".into()),
            }),
            location: Some(Location {
                city: Some(" Rio de Janeiro ".into()),
                state: Some("RJ".into()),
                country: None,
                postal_code: None,
            }),
            category: None,
            published_at: None,
            attributes: BTreeMap::from([("voltagem".to_string(), "127V".to_string())]),
            variant_key: None,
            gtin: None,
            provenance: vec![],
        }
    }

    #[test]
    fn a_product_has_one_code_in_every_store_and_a_wrong_number_is_none() {
        assert_eq!(
            product_code("7891129594487").as_deref(),
            Some("07891129594487")
        );
        // The same product in a store that writes the American form.
        assert_eq!(product_code("0036000291452"), product_code("36000291452"));
        for wrong in [
            "7891129594488",
            "",
            "abc",
            "0",
            "123",
            "2000000000008",
            "78911295944870001",
        ] {
            assert_eq!(product_code(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn shipping_is_free_only_with_an_explicit_label() {
        assert!(Shipping::from_raw_label(" Frete grátis ").unwrap().free);
        let paid = Shipping::from_raw_label("Frete R$ 19,90").unwrap();
        assert!(!paid.free);
        assert_eq!(paid.label, "Frete R$ 19,90");
        // A condition attached to it is not a promise of free delivery.
        assert!(
            !Shipping::from_raw_label("Frete grátis acima de R$ 199")
                .unwrap()
                .free
        );
        assert_eq!(Shipping::from_raw_label("  "), None);
    }

    #[test]
    fn condition_maps_only_explicit_labels() {
        assert_eq!(Condition::from_raw_label("Usado"), Condition::Used);
        assert_eq!(Condition::from_raw_label("Seminovo"), Condition::Used);
        assert_eq!(Condition::from_raw_label("Para peças"), Condition::ForParts);
        assert_eq!(
            Condition::from_raw_label("Recondicionado"),
            Condition::Refurbished
        );
        assert_eq!(Condition::from_raw_label("Novo"), Condition::New);
        // "sucata" alone is not proof of defect in free text; the explicit
        // label list is the rule and anything else stays unknown.
        assert_eq!(
            Condition::from_raw_label("caixa aberta"),
            Condition::Unknown
        );
        assert_eq!(Condition::from_raw_label("quase novo"), Condition::Unknown);
    }

    #[test]
    fn validation_keeps_unknown_price_and_sanitizes_text() {
        let clean = draft().validated().unwrap();
        assert_eq!(clean.native_id, "42");
        assert_eq!(clean.title, "Console usado");
        assert!(clean.price.is_none());
        assert_eq!(clean.description.as_deref(), Some("Descrição original"));
        assert_eq!(clean.seller.unwrap().name, None);
        assert_eq!(
            clean.location.unwrap().city.as_deref(),
            Some("Rio de Janeiro")
        );
    }

    #[test]
    fn validation_rejects_missing_identity_or_title() {
        let mut d = draft();
        d.native_id = "  ".into();
        assert_eq!(d.validated().unwrap_err().code, ErrorCode::InvalidListing);
        let mut d = draft();
        d.title = "".into();
        assert_eq!(d.validated().unwrap_err().code, ErrorCode::InvalidListing);
        let mut d = draft();
        d.native_id = "a b".into();
        assert!(d.validated().is_err());
    }

    #[test]
    fn price_kinds_separate_comparable_from_special() {
        assert!(PriceKind::Fixed.is_comparable_sale_price());
        assert!(PriceKind::Pix.is_comparable_sale_price());
        assert!(!PriceKind::Bid.is_comparable_sale_price());
        assert!(!PriceKind::Installment.is_comparable_sale_price());
        assert!(!PriceKind::Unknown.is_comparable_sale_price());
    }
}
