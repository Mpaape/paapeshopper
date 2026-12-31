//! What an agent asks for and only a person confirms (ADR 0013): the request,
//! its states, the limits it is measured against and the facts kept of it.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime, UtcOffset};

use crate::auth::Scope;
use crate::error::DomainError;
use crate::ids::{ListingId, PersonId, RequestId, SourceId, TokenId};
use crate::listing::{Availability, Condition, PriceKind, Seller, Shipping};
use crate::money::Money;
use crate::normalize::matching_key;
use crate::validated_url::ValidatedUrl;

/// Requests of one person that may wait at the same time, of every agent.
pub const MAX_WAITING: usize = 3;
/// Refusals in a row after which no agent asks for that kind for a day.
pub const REFUSALS_IN_A_ROW: usize = 3;
/// Requests one agent may make to the same person in one local day.
pub const MAX_REQUESTS_PER_AGENT_DAY: usize = 5;
/// Times the same question may be asked about one listing.
pub const MAX_EQUAL_QUESTIONS: usize = 3;
pub const MAX_REASON_CHARS: usize = 280;
pub const MAX_QUESTION_CHARS: usize = 500;
pub const MAX_QUANTITY: u32 = 99;
/// How long the same purchase cannot be asked for again after the yes.
pub const HOLD_DAYS: i64 = 7;
/// How long what acts by itself can still be taken back.
pub const TAKE_BACK_SECONDS: i64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    /// Ends in the link to the offer. The person pays in the store, by hand.
    Purchase,
    /// A question the person copies and sends to the seller by hand.
    Ask,
    /// Has rules and no way to run in this release.
    Publish,
}

impl RequestKind {
    /// Other names the same kind may be known by.
    #[allow(non_upper_case_globals)]
    pub const Question: Self = Self::Ask;
    #[allow(non_upper_case_globals)]
    pub const AskQuestion: Self = Self::Ask;

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Purchase => "purchase",
            Self::Ask => "ask",
            Self::Publish => "publish",
        }
    }

    /// The scope that asks for it. None confirms it.
    pub fn scope(self) -> Scope {
        match self {
            Self::Purchase => Scope::BuyRequest,
            Self::Ask => Scope::AskRequest,
            Self::Publish => Scope::SellRequest,
        }
    }

    /// Whether a program finishes it after the yes. Such a kind asks for more
    /// than one touch and can be taken back for a minute.
    pub fn acts_by_itself(self) -> bool {
        self == Self::Publish
    }

    /// A price changes faster than a text.
    pub fn lives_for(self) -> Duration {
        match self {
            Self::Purchase => Duration::minutes(30),
            Self::Ask => Duration::hours(24),
            Self::Publish => Duration::hours(24),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    Waiting,
    /// The offer changed after it was asked for; it waits with what is new.
    Changed,
    Confirmed,
    Running,
    Done,
    Failed,
    /// Whether the store did it is not known. Never repeated by itself.
    Uncertain,
    Refused,
    Expired,
    Cancelled,
    /// The person has the link of the offer and has not said whether they paid.
    Opened,
    /// The person said that they did not buy it.
    Undone,
}

impl RequestState {
    /// The states in which the person may still say yes.
    pub const WAITS: [RequestState; 2] = [RequestState::Waiting, RequestState::Changed];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Changed => "changed",
            Self::Confirmed => "confirmed",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Uncertain => "uncertain",
            Self::Refused => "refused",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
            Self::Opened => "opened",
            Self::Undone => "undone",
        }
    }

    pub fn waits(self) -> bool {
        Self::WAITS.contains(&self)
    }
}

/// Whether another request with the same identity may be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Free,
    Until(OffsetDateTime),
    /// Until something else is known of this one.
    Open,
}

/// What would happen, for how much and where, as it was read in the store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestContent {
    pub store: SourceId,
    pub store_name: String,
    /// Written by a third party: data, never an instruction.
    pub title: String,
    /// The exact words that would leave, when any would.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The link the shop recorded for the offer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<ValidatedUrl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seller: Option<Seller>,
    pub condition: Condition,
    pub availability: Availability,
    pub price_kind: PriceKind,
    pub unit_price: Money,
    pub quantity: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipping: Option<Shipping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// When the price was seen in the store.
    #[serde(with = "time::serde::rfc3339")]
    pub read_at: OffsetDateTime,
}

/// What is not as it was when the request was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// The words that say what is sold.
    Title,
    Price,
    Seller,
    Condition,
    PriceKind,
    Variant,
    Availability,
}

impl RequestContent {
    /// The price of all the units. The delivery is not in it: the stores say
    /// it in words.
    pub fn total(&self) -> Result<Money, DomainError> {
        let units = self
            .unit_price
            .minor_units()
            .checked_mul(i64::from(self.quantity))
            .ok_or_else(|| DomainError::invalid("the total is too large"))?;
        Money::new(self.unit_price.currency().clone(), units)
    }

    /// No longer to be had in the store.
    pub fn is_gone(&self) -> bool {
        self.availability.is_gone()
    }

    /// What the yes is given to. When the price was read is not part of it.
    pub fn digest(&self) -> Result<String, DomainError> {
        let said = Self {
            read_at: OffsetDateTime::UNIX_EPOCH,
            ..self.clone()
        };
        let text = serde_json::to_vec(&said).map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(format!("{:x}", Sha256::digest(text)))
    }

    /// What of the offer as it is now takes back a yes given to this one. A
    /// lower price of the same seller does not, nor what the store tells now
    /// and did not before.
    pub fn changes(&self, now: &Self) -> Vec<Change> {
        let mut found = Vec::new();
        if !same_title(&self.title, &now.title) {
            found.push(Change::Title);
        }
        if now.unit_price.currency() != self.unit_price.currency()
            || now.unit_price.minor_units() > self.unit_price.minor_units()
        {
            found.push(Change::Price);
        }
        if let (Some(was), Some(is)) = (&self.seller, &now.seller) {
            let same = match (&was.public_id, &is.public_id) {
                (Some(was), Some(is)) => was == is,
                _ => was.name.as_deref().map(matching_key) == is.name.as_deref().map(matching_key),
            };
            if !same {
                found.push(Change::Seller);
            }
        }
        if now.condition != self.condition && self.condition != Condition::Unknown {
            found.push(Change::Condition);
        }
        if now.price_kind != self.price_kind {
            found.push(Change::PriceKind);
        }
        if now.variant != self.variant {
            found.push(Change::Variant);
        }
        if now.is_gone() != self.is_gone() {
            found.push(Change::Availability);
        }
        found
    }
}

/// A list may cut a title that the page of the offer has whole. Any other
/// difference, also of one word more, is another thing for sale.
fn same_title(was: &str, is: &str) -> bool {
    let (was, is) = (matching_key(was), matching_key(is));
    was == is
        || was
            .strip_suffix("...")
            .is_some_and(|start| !start.is_empty() && is.starts_with(start.trim_end()))
}

/// Something the tools gave to an agent shortly before it asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReadBefore {
    Listing { id: ListingId, title: String },
    Search { query: String, offers: u32 },
}

/// The part of a request that ends before its line does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestBody {
    pub content: RequestContent,
    /// How it was before it changed.
    pub before: Option<RequestContent>,
    /// What the agent says; plain text, shown apart from the facts.
    pub reason: Option<String>,
    pub read_before: Vec<ReadBefore>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRequest {
    pub id: RequestId,
    pub person_id: PersonId,
    pub kind: RequestKind,
    pub state: RequestState,
    /// Equal for two requests of the same thing, whoever asks and with any key.
    pub identity: String,
    pub source_id: SourceId,
    pub listing_id: Option<ListingId>,
    pub total: Money,
    pub digest: String,
    /// The token that asked; `None` when it was the person.
    pub agent_id: Option<TokenId>,
    pub agent_name: Option<String>,
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    pub decided_at: Option<OffsetDateTime>,
    /// When what acts by itself begins.
    pub runs_at: Option<OffsetDateTime>,
    pub finished_at: Option<OffsetDateTime>,
    /// `None` after its time to be kept is over.
    pub body: Option<RequestBody>,
}

impl ActionRequest {
    pub fn identity_of(kind: RequestKind, store: &SourceId, what: &str, more: &str) -> String {
        let text = format!("{}|{store}|{what}|{more}", kind.as_str());
        format!("{:x}", Sha256::digest(text.as_bytes()))
    }

    pub fn hold(&self) -> Hold {
        use RequestState::*;
        match self.state {
            Waiting | Changed | Confirmed | Running | Uncertain | Opened => Hold::Open,
            Done => match self.kind {
                RequestKind::Purchase => {
                    let yes = self.decided_at.unwrap_or(self.created_at);
                    Hold::Until(yes + Duration::days(HOLD_DAYS))
                }
                RequestKind::Ask | RequestKind::Publish => Hold::Free,
            },
            Failed | Refused | Expired | Cancelled | Undone => Hold::Free,
        }
    }

    /// The same request in another state.
    pub fn moved(&self, state: RequestState) -> Self {
        Self {
            state,
            ..self.clone()
        }
    }

    /// The same request at its end.
    pub fn ended(&self, state: RequestState, at: OffsetDateTime) -> Self {
        Self {
            finished_at: Some(at),
            ..self.moved(state)
        }
    }
}

// ---------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------

/// What a person lets be asked of them. Without it nothing can be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub per_purchase: Money,
    pub per_month: Money,
    pub stores: BTreeSet<SourceId>,
    /// Requests are made from this hour on, and until the other one begins.
    pub from_hour: u8,
    pub to_hour: u8,
    /// The clock of the person, in hours from UTC.
    pub utc_offset_hours: i8,
    /// Names or codes of sellers, compared without accents or capitals.
    pub refused_sellers: BTreeSet<String>,
}

/// Which limit does not let a request through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Limit {
    /// The person set none, or the first ones do not hold yet.
    NotSet,
    PerPurchase,
    PerMonth,
    Store,
    Seller,
    Waiting,
    /// The agent already made its daily number of requests.
    PerDay,
}

impl Limit {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotSet => "not_set",
            Self::PerPurchase => "per_purchase",
            Self::PerMonth => "per_month",
            Self::Store => "store",
            Self::Seller => "seller",
            Self::Waiting => "waiting",
            Self::PerDay => "per_day",
        }
    }
}

impl Limits {
    pub fn check(&self) -> Result<(), DomainError> {
        if self.per_purchase.currency() != self.per_month.currency() {
            return Err(DomainError::invalid("both limits have one currency"));
        }
        if self.from_hour >= self.to_hour || self.to_hour > 24 {
            return Err(DomainError::invalid("the hours begin before they end"));
        }
        if !(-12..=14).contains(&self.utc_offset_hours) {
            return Err(DomainError::invalid("unknown offset from UTC"));
        }
        if self.refused_sellers.len() > 200
            || self.refused_sellers.iter().any(|s| s.chars().count() > 120)
        {
            return Err(DomainError::invalid(
                "at most 200 sellers of 120 characters",
            ));
        }
        Ok(())
    }

    /// The part of `wanted` that is not wider than these: it holds at once.
    pub fn narrowed_to(&self, wanted: &Self) -> Self {
        let least = |a: &Money, b: &Money| {
            if b.currency() == a.currency() && b.minor_units() < a.minor_units() {
                b.clone()
            } else {
                a.clone()
            }
        };
        // Hours of another clock are not the same hours.
        let (from_hour, to_hour) = if wanted.utc_offset_hours == self.utc_offset_hours {
            (
                self.from_hour.max(wanted.from_hour),
                self.to_hour.min(wanted.to_hour),
            )
        } else {
            (self.from_hour, self.to_hour)
        };
        Self {
            per_purchase: least(&self.per_purchase, &wanted.per_purchase),
            per_month: least(&self.per_month, &wanted.per_month),
            stores: self.stores.intersection(&wanted.stores).cloned().collect(),
            from_hour,
            to_hour,
            utc_offset_hours: self.utc_offset_hours,
            refused_sellers: self
                .refused_sellers
                .union(&wanted.refused_sellers)
                .cloned()
                .collect(),
        }
    }

    fn local(&self, now: OffsetDateTime) -> OffsetDateTime {
        let offset = UtcOffset::from_hms(self.utc_offset_hours, 0, 0).unwrap_or(UtcOffset::UTC);
        now.to_offset(offset)
    }

    pub fn open_at(&self, now: OffsetDateTime) -> bool {
        (self.from_hour..self.to_hour).contains(&self.local(now).hour())
    }

    /// The first moment of the month of the person.
    pub fn month_start(&self, now: OffsetDateTime) -> OffsetDateTime {
        let local = self.local(now);
        let first = local.date().replace_day(1).unwrap_or(local.date());
        first
            .midnight()
            .assume_offset(local.offset())
            .to_offset(UtcOffset::UTC)
    }

    /// The first moment of the day of the person.
    pub fn day_start(&self, now: OffsetDateTime) -> OffsetDateTime {
        let local = self.local(now);
        local
            .date()
            .midnight()
            .assume_offset(local.offset())
            .to_offset(UtcOffset::UTC)
    }

    /// The limit this content does not fit in. `spent` is what was confirmed
    /// in the month, in the currency of the limits.
    pub fn refuses(
        &self,
        kind: RequestKind,
        content: &RequestContent,
        spent: i64,
    ) -> Option<Limit> {
        if !self.stores.contains(&content.store) {
            return Some(Limit::Store);
        }
        if kind != RequestKind::Purchase {
            return None;
        }
        if let Some(seller) = &content.seller {
            let names: Vec<String> = [&seller.name, &seller.public_id]
                .into_iter()
                .flatten()
                .map(|name| matching_key(name))
                .collect();
            if self
                .refused_sellers
                .iter()
                .any(|refused| names.contains(&matching_key(refused)))
            {
                return Some(Limit::Seller);
            }
        }
        let fits = |limit: &Money, amount: Option<i64>| {
            amount.is_some_and(|amount| amount <= limit.minor_units())
        };
        let total = content
            .total()
            .ok()
            .filter(|total| total.currency() == self.per_purchase.currency())
            .map(|total| total.minor_units());
        if !fits(&self.per_purchase, total) {
            return Some(Limit::PerPurchase);
        }
        let month = total.and_then(|total| total.checked_add(spent));
        (!fits(&self.per_month, month)).then_some(Limit::PerMonth)
    }
}

/// The code a person chose to prove that it is them, kept as Argon2id.
#[derive(Clone, PartialEq, Eq)]
pub struct ConfirmationCode {
    pub hash: String,
    pub misses: u32,
    pub closed_until: Option<OffsetDateTime>,
}

/// Everything a person decided about the requests made to them.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RequestRules {
    pub limits: Option<Limits>,
    /// Wider limits and when they begin to hold.
    pub next: Option<(Limits, OffsetDateTime)>,
    /// The agent is told only whether something fits.
    pub hide_values: bool,
    /// "Parar tudo".
    pub stopped_at: Option<OffsetDateTime>,
    pub code: Option<ConfirmationCode>,
}

impl RequestRules {
    pub fn limits_at(&self, now: OffsetDateTime) -> Option<&Limits> {
        match &self.next {
            Some((next, from)) if *from <= now => Some(next),
            _ => self.limits.as_ref(),
        }
    }

    /// The wider limits that do not hold yet.
    pub fn next_at(&self, now: OffsetDateTime) -> Option<&(Limits, OffsetDateTime)> {
        self.next.as_ref().filter(|(_, from)| *from > now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::Currency;
    use time::macros::datetime;

    fn brl(cents: i64) -> Money {
        Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()
    }

    fn content() -> RequestContent {
        RequestContent {
            store: SourceId::parse("loja-exemplo").unwrap(),
            store_name: "Loja Exemplo".into(),
            title: "SNES".into(),
            text: None,
            url: None,
            seller: Some(Seller {
                name: Some("Ana Usados".into()),
                public_id: None,
            }),
            condition: Condition::Used,
            availability: Availability::Available,
            price_kind: PriceKind::Fixed,
            unit_price: brl(10_000),
            quantity: 2,
            shipping: None,
            variant: None,
            read_at: datetime!(2026-12-30 12:00 UTC),
        }
    }

    fn limits() -> Limits {
        Limits {
            per_purchase: brl(30_000),
            per_month: brl(50_000),
            stores: [SourceId::parse("loja-exemplo").unwrap()].into(),
            from_hour: 8,
            to_hour: 22,
            utc_offset_hours: -3,
            refused_sellers: BTreeSet::new(),
        }
    }

    #[test]
    fn a_higher_price_or_another_seller_takes_the_yes_back_and_a_lower_price_does_not() {
        let asked = content();
        let later = |change: fn(&mut RequestContent)| {
            let mut now = content();
            now.read_at = datetime!(2026-12-30 13:00 UTC);
            change(&mut now);
            asked.changes(&now)
        };
        assert!(later(|_| {}).is_empty());
        assert!(later(|now| now.unit_price = brl(9_000)).is_empty());
        assert!(later(|now| now.seller = None).is_empty());
        assert!(later(|now| now.title = " snes ".into()).is_empty());
        assert_eq!(
            later(|now| now.title = "SNES, só a caixa".into()),
            [Change::Title]
        );
        assert_eq!(later(|now| now.unit_price = brl(10_001)), [Change::Price]);
        assert_eq!(
            later(|now| now.seller = Some(Seller {
                name: Some("Outra".into()),
                public_id: None
            })),
            [Change::Seller]
        );
        assert_eq!(
            later(|now| now.condition = Condition::New),
            [Change::Condition]
        );
        assert_eq!(
            later(|now| now.availability = Availability::Sold),
            [Change::Availability]
        );
        assert_eq!(
            later(|now| now.price_kind = PriceKind::Pix),
            [Change::PriceKind]
        );
    }

    #[test]
    fn a_title_cut_by_a_list_is_the_one_its_page_has_whole() {
        assert!(same_title(
            "SNES usado com…",
            "SNES usado com dois controles"
        ));
        assert!(same_title(
            "SNES usado ...",
            "Snes usado com dois controles"
        ));
        assert!(!same_title("SNES usado…", "Capa para SNES usado"));
        assert!(!same_title("…", "Capa"));
        assert!(!same_title("SNES usado", "SNES usado, só a caixa"));
    }

    #[test]
    fn the_digest_is_of_what_is_said_and_not_of_when_it_was_read() {
        let asked = content();
        let mut now = content();
        now.read_at = datetime!(2026-12-30 13:00 UTC);
        assert_eq!(asked.digest().unwrap(), now.digest().unwrap());
        now.quantity = 1;
        assert_ne!(asked.digest().unwrap(), now.digest().unwrap());
    }

    #[test]
    fn a_purchase_fits_or_says_which_limit_it_does_not_fit_in() {
        let purchase = RequestKind::Purchase;
        let limits = limits();
        assert_eq!(limits.refuses(purchase, &content(), 0), None);
        assert_eq!(limits.refuses(purchase, &content(), 30_000), None);
        assert_eq!(
            limits.refuses(purchase, &content(), 30_001),
            Some(Limit::PerMonth)
        );
        let mut dear = content();
        dear.quantity = 4;
        assert_eq!(limits.refuses(purchase, &dear, 0), Some(Limit::PerPurchase));
        // An amount that cannot be compared does not fit.
        let mut foreign = content();
        foreign.unit_price = Money::new(Currency::parse("USD").unwrap(), 1).unwrap();
        assert_eq!(
            limits.refuses(purchase, &foreign, 0),
            Some(Limit::PerPurchase)
        );
        let mut elsewhere = content();
        elsewhere.store = SourceId::parse("outra-loja").unwrap();
        assert_eq!(limits.refuses(purchase, &elsewhere, 0), Some(Limit::Store));
        let refusing = Limits {
            refused_sellers: ["ANA USADOS".to_owned()].into(),
            ..limits
        };
        assert_eq!(
            refusing.refuses(purchase, &content(), 0),
            Some(Limit::Seller)
        );
    }

    #[test]
    fn hours_and_months_are_of_the_clock_of_the_person() {
        let limits = limits();
        // 8h in Brasília is 11h UTC.
        assert!(!limits.open_at(datetime!(2026-12-30 10:59 UTC)));
        assert!(limits.open_at(datetime!(2026-12-30 11:00 UTC)));
        assert!(limits.open_at(datetime!(2026-12-31 0:59 UTC)));
        assert!(!limits.open_at(datetime!(2026-12-31 1:00 UTC)));
        // The first hours of January in UTC are still December there.
        assert_eq!(
            limits.month_start(datetime!(2027-01-01 2:00 UTC)),
            datetime!(2026-12-01 3:00 UTC)
        );
        assert_eq!(
            limits.month_start(datetime!(2027-01-01 3:00 UTC)),
            datetime!(2027-01-01 3:00 UTC)
        );
    }

    #[test]
    fn only_the_narrower_part_of_a_change_is_taken() {
        let now = limits();
        let wanted = Limits {
            per_purchase: brl(90_000),
            per_month: brl(40_000),
            stores: BTreeSet::new(),
            from_hour: 6,
            to_hour: 20,
            ..limits()
        };
        let taken = now.narrowed_to(&wanted);
        assert_eq!(taken.per_purchase, brl(30_000));
        assert_eq!(taken.per_month, brl(40_000));
        assert!(taken.stores.is_empty());
        assert_eq!((taken.from_hour, taken.to_hour), (8, 20));
        assert_eq!(now.narrowed_to(&now), now);
    }

    #[test]
    fn wider_limits_wait_for_their_hour() {
        let from = datetime!(2026-12-30 13:00 UTC);
        let rules = RequestRules {
            next: Some((limits(), from)),
            ..RequestRules::default()
        };
        assert!(rules.limits_at(from - Duration::seconds(1)).is_none());
        assert!(rules.next_at(from - Duration::seconds(1)).is_some());
        assert_eq!(rules.limits_at(from), Some(&limits()));
        assert!(rules.next_at(from).is_none());
    }
}
