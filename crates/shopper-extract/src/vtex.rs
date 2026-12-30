//! Products as VTEX answers them. The catalogue and the search API write the
//! same product, so one reader serves every store on the platform. Only the
//! fields used here are kept while the answer is read: a store may write a
//! megabyte about a dozen products.

use std::collections::BTreeMap;

use serde::Deserialize;
use shopper_domain::{
    Availability, Currency, ErrorCode, FieldProvenance, Installments, ListingDraft, Money,
    PriceKind, Seller, SourceError, ValidatedUrl,
};

use crate::execute::{html_text, item_url};
use crate::manifest::{CompiledOperation, CompiledSource};

/// Cards anybody may have. A plan of the store's own card is not the price
/// everybody pays.
const COMMON_CARDS: [&str; 8] = [
    "visa",
    "mastercard",
    "american express",
    "elo",
    "hipercard",
    "diners",
    "diners club",
    "discover",
];

#[derive(Deserialize)]
#[serde(untagged)]
enum Answer {
    Catalogue(Vec<Product>),
    Search {
        products: Vec<Product>,
        #[serde(default)]
        redirect: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Product {
    #[serde(default)]
    product_name: Option<String>,
    #[serde(default)]
    link_text: Option<String>,
    #[serde(default)]
    brand: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    categories: Option<Vec<String>>,
    #[serde(default)]
    items: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    #[serde(default)]
    ean: Option<String>,
    #[serde(default)]
    images: Vec<Image>,
    #[serde(default)]
    sellers: Vec<StoreSeller>,
}

#[derive(Deserialize)]
struct Image {
    #[serde(rename = "imageUrl", default)]
    url: Option<String>,
}

#[derive(Deserialize)]
struct StoreSeller {
    #[serde(rename = "sellerName", default)]
    name: Option<String>,
    #[serde(rename = "sellerDefault", default)]
    default: Option<bool>,
    // The platform's own spelling.
    #[serde(rename = "commertialOffer", default)]
    offer: Option<Offer>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Offer {
    #[serde(default)]
    price: Option<f64>,
    #[serde(default)]
    list_price: Option<f64>,
    #[serde(default)]
    available_quantity: Option<f64>,
    #[serde(default)]
    is_available: Option<bool>,
    #[serde(default)]
    installments: Option<Vec<Plan>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Plan {
    #[serde(default)]
    value: Option<f64>,
    #[serde(default)]
    interest_rate: Option<f64>,
    #[serde(default)]
    number_of_installments: Option<u16>,
    #[serde(default)]
    payment_system_name: Option<String>,
}

impl Offer {
    fn available(&self) -> bool {
        self.price.is_some_and(|price| price > 0.0)
            && self
                .is_available
                .or(self.available_quantity.map(|quantity| quantity > 0.0))
                .unwrap_or(false)
    }

    /// The longest plan without interest on a card anybody may have.
    fn plan(&self, currency: &Currency) -> Option<Installments> {
        self.installments
            .iter()
            .flatten()
            .filter(|plan| plan.interest_rate == Some(0.0))
            .filter(|plan| {
                plan.payment_system_name.as_deref().is_some_and(|name| {
                    let name = name.trim().to_lowercase();
                    COMMON_CARDS.contains(&name.as_str())
                })
            })
            .filter_map(|plan| {
                let count = plan
                    .number_of_installments
                    .filter(|n| (2..=120).contains(n))?;
                let amount = amount(plan.value?, currency)?;
                Some(Installments { count, amount })
            })
            .max_by_key(|plan| plan.count)
    }
}

/// An amount in units, as the platform writes it, in cents.
fn amount(value: f64, currency: &Currency) -> Option<Money> {
    if !value.is_finite() || value <= 0.0 || value > 1e10 {
        return None;
    }
    shopper_domain::parse_localized(&format!("{value:.2}"), "en-US", currency).ok()
}

/// What the store answered, product by product.
pub struct Products(Vec<Product>);

/// Reads the answer. A store may answer a word with the address of a page of
/// its own instead of results: that is neither an error nor "nothing found".
pub fn read(body: &str) -> Result<Products, SourceError> {
    let answer: Answer = serde_json::from_str(body).map_err(|_| {
        SourceError::new(
            ErrorCode::InvalidPayload,
            "the answer is not a list of products of this platform",
        )
    })?;
    match answer {
        Answer::Catalogue(products) => Ok(Products(products)),
        Answer::Search { products, redirect } => {
            if products.is_empty() && redirect.is_some_and(|to| !to.trim().is_empty()) {
                return Err(SourceError::new(
                    ErrorCode::UnsupportedOperation,
                    "the store sends this word to a page of its own instead of answering it",
                ));
            }
            Ok(Products(products))
        }
    }
}

impl Products {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Drafts of the products that can be told apart, and how many could not.
    pub fn drafts(
        self,
        source: &CompiledSource,
        op: &CompiledOperation,
        base: &ValidatedUrl,
        with_description: bool,
    ) -> (Vec<ListingDraft>, u32) {
        let mut drafts = Vec::new();
        let mut rejected = 0;
        for product in self.0.into_iter().take(op.max_items) {
            match draft(product, source, op, base, with_description) {
                Some(found) => drafts.push(found),
                None => rejected += 1,
            }
        }
        (drafts, rejected)
    }
}

fn draft(
    product: Product,
    source: &CompiledSource,
    op: &CompiledOperation,
    base: &ValidatedUrl,
    with_description: bool,
) -> Option<ListingDraft> {
    let native_id = product.link_text.filter(|text| !text.trim().is_empty())?;
    let title = product.product_name?;
    let url = item_url(source, op, &native_id)?;
    let currency = op.spec.currencies.first()?;

    // What one can buy of each variant, from the store's own seller when it
    // has it, otherwise from the cheapest one.
    let in_units = |offer: &Offer| offer.price.unwrap_or(f64::MAX);
    let variants = product.items.iter().filter_map(|item| {
        let open = || {
            item.sellers.iter().filter_map(|seller| {
                let offer = seller.offer.as_ref().filter(|offer| offer.available())?;
                Some((seller, offer))
            })
        };
        open()
            .find(|(seller, _)| seller.default == Some(true))
            .or_else(|| open().min_by(|(_, a), (_, b)| in_units(a).total_cmp(&in_units(b))))
            .map(|(seller, offer)| (item, seller, offer))
    });
    // The title names the product and not the variant: when a bottle of 50 ml
    // and one of 100 ml have two prices, the lowest is where it starts from.
    let variants: Vec<_> = variants.collect();
    let from = variants
        .windows(2)
        .any(|pair| in_units(pair[0].2) != in_units(pair[1].2));
    let chosen = if from {
        variants
            .into_iter()
            .min_by(|a, b| in_units(a.2).total_cmp(&in_units(b.2)))
    } else {
        variants.into_iter().next()
    };
    let item = chosen.map(|(item, ..)| item).or(product.items.first());
    let offer = chosen.map(|(.., offer)| offer);
    let price = offer.and_then(|offer| amount(offer.price?, currency));
    let previous_price = offer
        .and_then(|offer| amount(offer.list_price?, currency))
        .filter(|before| {
            price
                .as_ref()
                .is_some_and(|now| before.minor_units() > now.minor_units())
        });
    let mut photos = item
        .into_iter()
        .flat_map(|item| &item.images)
        .filter_map(|image| base.join(image.url.as_deref()?.trim()).ok())
        .filter(|url| {
            url.host()
                .is_some_and(|host| source.image_host_allowed(&host))
        });
    let image_url = photos.next();
    let gallery = if with_description {
        photos.collect()
    } else {
        Vec::new()
    };

    let mut attributes = BTreeMap::new();
    let brand = product.brand.as_deref().map(str::trim).unwrap_or("");
    if !brand.is_empty() && !brand.eq_ignore_ascii_case("Não Disponível") {
        attributes.insert("marca".to_owned(), brand.to_owned());
    }
    let availability = match (offer, product.items.is_empty()) {
        (Some(_), _) => Availability::Available,
        (None, false) => Availability::OutOfStock,
        (None, true) => Availability::Unknown,
    };
    let seen = |field: &str, path: &str, raw: Option<String>| FieldProvenance {
        field: field.to_owned(),
        method: "json".to_owned(),
        extractor_version: op.extractor_version.clone(),
        path: Some(path.to_owned()),
        raw: raw.map(|raw| raw.chars().take(120).collect()),
    };
    let mut provenance = vec![
        seen("title", "productName", None),
        seen("url", "linkText", None),
    ];
    if let Some(offer) = offer {
        provenance.push(seen(
            "price",
            "items[].sellers[].commertialOffer.Price",
            offer.price.map(|price| price.to_string()),
        ));
    }

    ListingDraft {
        native_id,
        title,
        url,
        price_kind: match (&price, from) {
            (None, _) => PriceKind::Unknown,
            (Some(_), true) => PriceKind::From,
            (Some(_), false) => PriceKind::Fixed,
        },
        price,
        previous_price,
        shipping: None,
        installments: offer.and_then(|offer| offer.plan(currency)),
        condition: source.condition,
        condition_raw: None,
        availability,
        availability_raw: None,
        description: product
            .description
            .filter(|_| with_description)
            .map(|text| html_text(&text)),
        image_url,
        gallery,
        seller: chosen
            .and_then(|(_, seller, _)| seller.name.clone())
            .map(|name| Seller {
                name: Some(name),
                public_id: None,
            }),
        location: None,
        category: product
            .categories
            .iter()
            .flatten()
            .next()
            .and_then(|path| path.trim_matches('/').rsplit('/').next())
            .map(str::to_owned),
        published_at: None,
        attributes,
        variant_key: None,
        gtin: item.and_then(|item| item.ean.clone()),
        provenance,
    }
    .validated()
    .ok()
}
