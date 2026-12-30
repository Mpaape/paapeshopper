//! Android devices that read offers for one person: what the shop and the
//! program beside the device say to each other, and what is kept of a device.
//!
//! The device always calls the shop. What it says is checked here before it
//! becomes a listing: a device is a source like any other, not a trusted part.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::error::{DomainError, ErrorCode, SourceError};
use crate::ids::{DeviceId, JobId, PersonId, SourceId};
use crate::listing::{ListingDraft, PriceKind, Seller, Shipping};
use crate::money::{Installments, Money};
use crate::normalize::{matching_key, sanitize_text};
use crate::validated_url::ValidatedUrl;

/// Changes when the two sides would no longer understand each other.
pub const PROTOCOL: u16 = 1;
/// Offers one report may carry; a screen shows far fewer.
pub const MAX_OFFERS_PER_REPORT: usize = 60;
/// A picture is a small cut of the screen.
pub const MAX_PICTURE_BYTES: usize = 60_000;
/// Path of the shop where the pictures cut by a device are served.
pub const PICTURE_PATH: &str = "/pictures/";

pub const STATED_RATING: &str = "Avaliação";
pub const STATED_SOLD: &str = "Vendidos";
pub const STATED_OFFICIAL: &str = "Loja oficial";
pub const STATED_SPONSORED: &str = "Anúncio patrocinado";
pub const STATED_DELIVERY: &str = "Entrega";
pub const STATED_PLAN: &str = "Parcelamento";
pub const STATED_OTHER_PRICE: &str = "Em outros meios";
/// On what the price depends, in the words of the application.
pub const STATED_NOTE: &str = "Preço válido";
pub const STATED_FROM: &str = "Lido em";
/// Present only while the address opens a search for the title instead of the
/// offer itself.
pub const STATED_LINK: &str = "Link";

/// The attributes a card shows, taken from all a listing has.
pub fn stated_on_card(attributes: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    [
        STATED_RATING,
        STATED_SOLD,
        STATED_OFFICIAL,
        STATED_SPONSORED,
        STATED_NOTE,
        STATED_LINK,
    ]
    .into_iter()
    .filter_map(|key| {
        attributes
            .get(key)
            .map(|value| (key.to_owned(), value.clone()))
    })
    .collect()
}

/// Something only a person can solve on the device, or that the device lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Need {
    /// The program runs, but no Android answers it.
    Unplugged,
    Locked,
    AppMissing,
    /// The application ends itself when it should show results.
    AppCloses,
    SignedOut,
    /// The application asks to prove that a person is there.
    Challenge,
    /// The screen is not the one the description of the application knows.
    UnknownScreen,
}

impl Need {
    /// The store waits for the person after this. A screen nobody described
    /// may be a verification in other words.
    pub fn stops_the_store(self) -> bool {
        matches!(
            self,
            Self::SignedOut | Self::Challenge | Self::UnknownScreen
        )
    }

    /// What happened and what to do, in the words of the pages.
    pub fn words(self, app: &str) -> String {
        match self {
            Self::Unplugged => {
                "O programa responde, mas o Android não. Confira o cabo ou ligue o aparelho.".into()
            }
            Self::Locked => "A tela está bloqueada. Desbloqueie o aparelho.".into(),
            Self::AppMissing => format!("O aplicativo {app} não está instalado neste aparelho."),
            Self::AppCloses => format!(
                "O aplicativo {app} fecha sozinho neste aparelho ao abrir a busca. Reinicie o programa do aparelho para tentar de novo, ou use outro aparelho."
            ),
            Self::SignedOut => format!("A conta saiu do {app}. Entre de novo no aparelho."),
            Self::Challenge => format!(
                "O {app} pede uma verificação. Resolva no aparelho; o PaapeShopper não passa por ela."
            ),
            Self::UnknownScreen => format!(
                "O {app} mostrou uma tela que o leitor não conhece. Pode ser uma verificação: olhe o aparelho antes de continuar."
            ),
        }
    }

    pub fn error(self, app: &str) -> SourceError {
        let code = match self {
            Self::SignedOut => ErrorCode::AuthRequired,
            Self::Challenge => ErrorCode::ChallengeRequired,
            Self::UnknownScreen => ErrorCode::SelectorDrift,
            _ => ErrorCode::UpstreamUnavailable,
        };
        SourceError::new(code, self.words(app))
    }
}

/// One application the program knows how to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppState {
    pub app: SourceId,
    pub name: String,
    /// False while nobody saw this description read real results: the shop
    /// shows the application and does not search in it.
    pub proven: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub need: Option<Need>,
}

impl AppState {
    pub fn searchable(&self) -> bool {
        self.proven && !matches!(self.need, Some(Need::AppMissing | Need::AppCloses))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairRequest {
    pub protocol: u16,
    pub code: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paired {
    pub device_id: DeviceId,
    pub token: String,
}

/// The device says how it is and asks for work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub protocol: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub need: Option<Need>,
    #[serde(default)]
    pub apps: Vec<AppState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<Work>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    pub id: JobId,
    pub app: SourceId,
    pub task: Task,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Task {
    /// Read the list for these words, then the links of the first offers.
    Search { words: String, links: u8 },
    /// Read the link of one offer that was seen before.
    Link {
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        price: Option<Money>,
        /// The official store of the offer, when the application names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        store: Option<String>,
    },
}

/// An offer as the screen states it. `key` is only the device's own way to
/// name it again in the same work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadOffer {
    pub key: u32,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Money>,
    #[serde(default)]
    pub price_kind: PriceKind,
    /// On what the price depends, such as a way to pay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Money>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installments: Option<Installments>,
    /// The line of the instalments as printed, with or without interest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_price: Option<Money>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sold: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub official_store: Option<String>,
    #[serde(default)]
    pub free_delivery: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
    #[serde(default)]
    pub sponsored: bool,
    /// Opens a search for the title in the store.
    pub search_url: String,
    /// JPEG in base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadLink {
    pub key: u32,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// More offers may come. A report without any only says "still here".
    #[default]
    Reading,
    /// The list ended; links may still come.
    Listed,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Report {
    #[serde(default)]
    pub stage: Stage,
    #[serde(default)]
    pub offers: Vec<ReadOffer>,
    #[serde(default)]
    pub links: Vec<ReadLink>,
    /// The application itself said that it found nothing.
    #[serde(default)]
    pub empty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Need>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportReply {
    /// False when nobody waits for this work any more, or another search
    /// needs the device: it stops where it is.
    pub go_on: bool,
    /// Offers of this report whose link is already known.
    #[serde(default)]
    pub known: Vec<u32>,
}

/// The last search a device did, for its owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastSearch {
    pub words: String,
    pub app: SourceId,
    pub at: OffsetDateTime,
    pub found: u32,
}

/// What is kept of a paired device. The token itself is never stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub id: DeviceId,
    pub person_id: PersonId,
    pub name: String,
    #[serde(skip_serializing, default)]
    pub token_hash: String,
    pub paired_at: OffsetDateTime,
    pub last_seen_at: Option<OffsetDateTime>,
    #[serde(default)]
    pub apps: Vec<AppState>,
    pub last_search: Option<LastSearch>,
}

pub fn device_name(raw: &str) -> Result<String, DomainError> {
    let name = sanitize_text(raw, 60).replace(['\n', '\t'], " ");
    if name.is_empty() {
        return Err(DomainError::invalid("a device needs a name"));
    }
    Ok(name)
}

/// The scope of what only one person may see.
pub fn person_scope(person: &PersonId) -> String {
    format!("person:{person}")
}

/// What identifies an offer whose number the application does not show:
/// title, seller and price. A new price is then a new offer, because two
/// sellers may use one title and their prices must not become one history.
fn identity(offer: &ReadOffer) -> String {
    let price = offer
        .price
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    [
        matching_key(&offer.title),
        offer
            .official_store
            .as_deref()
            .map(matching_key)
            .unwrap_or_default(),
        price,
    ]
    .join("|")
}

impl ReadOffer {
    /// The listing this offer states. `hash` turns the identity into a short
    /// name; `from` is where it was read; `exact` is the link of this very
    /// offer when it is known.
    pub fn draft(
        &self,
        hash: impl Fn(&str) -> String,
        from: &str,
        exact: Option<ValidatedUrl>,
        picture: Option<ValidatedUrl>,
    ) -> Result<ListingDraft, SourceError> {
        let invalid = |what: &str| SourceError::new(ErrorCode::InvalidListing, what.to_owned());
        let mut attributes = BTreeMap::new();
        let mut state = |key: &str, value: Option<String>| {
            if let Some(value) = value {
                attributes.insert(key.to_owned(), value);
            }
        };
        state(STATED_RATING, self.rating.clone());
        state(STATED_SOLD, self.sold.clone());
        state(STATED_OFFICIAL, self.official_store.clone());
        state(STATED_SPONSORED, self.sponsored.then(|| "Sim".to_owned()));
        state(STATED_NOTE, self.price_note.clone());
        state(STATED_DELIVERY, self.delivery.clone());
        state(STATED_PLAN, self.plan.clone());
        state(
            STATED_OTHER_PRICE,
            self.other_price
                .as_ref()
                .map(|price| price.format_localized("pt-BR")),
        );
        state(STATED_FROM, Some(from.to_owned()));
        let url = match exact {
            Some(url) => url,
            None => {
                state(STATED_LINK, Some("Busca pelo título na loja".to_owned()));
                ValidatedUrl::parse(&self.search_url)
                    .map_err(|_| invalid("offer without an address"))?
            }
        };
        let same = |other: &Money| {
            self.price
                .as_ref()
                .is_some_and(|price| price.currency() == other.currency())
        };
        ListingDraft {
            gtin: None,
            native_id: hash(&identity(self)),
            title: self.title.clone(),
            url,
            price: self.price.clone(),
            price_kind: if self.price.is_some() {
                self.price_kind
            } else {
                PriceKind::Unknown
            },
            previous_price: self.before.clone().filter(|before| same(before)),
            shipping: self
                .free_delivery
                .then(|| Shipping::from_raw_label("Frete grátis"))
                .flatten(),
            installments: self.installments.clone().filter(|plan| same(&plan.amount)),
            condition: Default::default(),
            condition_raw: None,
            availability: Default::default(),
            availability_raw: None,
            description: None,
            image_url: picture,
            gallery: Vec::new(),
            seller: self.official_store.clone().map(|name| Seller {
                name: Some(name),
                public_id: None,
            }),
            location: None,
            category: None,
            published_at: None,
            attributes,
            variant_key: None,
            provenance: Vec::new(),
        }
        .validated()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::Currency;

    fn offer(price: i64) -> ReadOffer {
        ReadOffer {
            key: 1,
            title: "Cafeteira de teste 1 L".into(),
            price: Some(Money::new(Currency::parse("BRL").unwrap(), price).unwrap()),
            price_kind: PriceKind::Pix,
            price_note: Some("no Pix".into()),
            before: None,
            installments: None,
            plan: None,
            other_price: None,
            rating: Some("4.8".into()),
            sold: Some("+100".into()),
            official_store: None,
            free_delivery: true,
            delivery: Some("Domingo".into()),
            sponsored: true,
            search_url: "https://store.example.org/cafeteira".into(),
            picture: None,
        }
    }

    #[test]
    fn an_offer_keeps_what_the_screen_said_and_owns_up_to_a_search_link() {
        let draft = offer(12_990)
            .draft(str::to_owned, "aparelho Teste", None, None)
            .unwrap_err();
        // A native id has no spaces: the caller must hash the identity.
        assert_eq!(draft.code, ErrorCode::InvalidListing);
        let hash = |text: &str| format!("h{}", text.len());
        let draft = offer(12_990)
            .draft(hash, "aparelho Teste", None, None)
            .unwrap();
        assert_eq!(draft.price.unwrap().minor_units(), 12_990);
        assert_eq!(draft.price_kind, PriceKind::Pix);
        assert!(draft.shipping.unwrap().free);
        assert_eq!(draft.attributes[STATED_SPONSORED], "Sim");
        assert!(draft.attributes.contains_key(STATED_LINK));
        let link = ValidatedUrl::parse("https://store.example.org/p/1").unwrap();
        let exact = offer(12_990)
            .draft(hash, "aparelho Teste", Some(link.clone()), None)
            .unwrap();
        assert_eq!(exact.url, link);
        assert!(!exact.attributes.contains_key(STATED_LINK));
    }

    #[test]
    fn another_price_is_another_offer() {
        assert_ne!(identity(&offer(100)), identity(&offer(200)));
        assert_eq!(identity(&offer(100)), identity(&offer(100)));
    }

    #[test]
    fn an_application_without_proof_is_not_searched() {
        let mut app = AppState {
            app: SourceId::parse("loja").unwrap(),
            name: "Loja".into(),
            proven: false,
            need: None,
        };
        assert!(!app.searchable());
        app.proven = true;
        assert!(app.searchable());
        app.need = Some(Need::AppCloses);
        assert!(!app.searchable());
    }
}
