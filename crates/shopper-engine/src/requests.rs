//! What an agent may ask for. Nothing here acts in a store and nothing here
//! confirms: a request waits for the person, on a page (see [`person`]).

pub mod person;

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use shopper_domain::auth::{Principal, Scope, TokenRecord};
use shopper_domain::contacts::{cover_contacts, has_hidden_characters, personal_data};
use shopper_domain::ports::Ran;
use shopper_domain::requests::{
    ActionRequest, Limit, Limits, ReadBefore, RequestBody, RequestContent, RequestKind,
    RequestRules, RequestState, MAX_EQUAL_QUESTIONS, MAX_QUANTITY, MAX_QUESTION_CHARS,
    MAX_REASON_CHARS, MAX_REQUESTS_PER_AGENT_DAY, MAX_WAITING, REFUSALS_IN_A_ROW,
};
use shopper_domain::search::{ListingCard, ListingDetail, SearchPage};
use shopper_domain::{
    Availability, Condition, Currency, DomainError, ErrorCode, ListingId, Money, PersonId,
    PriceKind, RequestId, SourceId, TokenId,
};
use time::{Duration, OffsetDateTime};

use crate::activity::Fact;
use crate::capabilities::{way_of, Act, Way};
use crate::error::EngineError;
use crate::Engine;

/// How long a store may take to tell the price again.
const READ_AGAIN: std::time::Duration = std::time::Duration::from_secs(10);
/// What an agent read longer ago than this did not lead to its request.
const READ_BEFORE_MINUTES: i64 = 30;
const READ_BEFORE_ITEMS: usize = 10;

/// What the requests need while the program runs.
#[derive(Default)]
pub(crate) struct Desk {
    /// Held while a request is measured against the limits and written, so
    /// two of them never both take the last of the month.
    pub(crate) deciding: tokio::sync::Mutex<()>,
    read: Mutex<HashMap<TokenId, VecDeque<(OffsetDateTime, ReadBefore)>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurchaseAsk {
    pub listing_id: ListingId,
    pub quantity: u32,
    pub variant: Option<String>,
    pub reason: Option<String>,
}

/// A question the person copies and sends to the seller, by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionAsk {
    pub listing_id: ListingId,
    pub question: String,
    pub reason: Option<String>,
}

/// Another name for [`QuestionAsk`].
pub type AskQuestion = QuestionAsk;

/// The draft of a listing. Nothing publishes it in this release: without a
/// runner it is not even written down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishAsk {
    pub store: SourceId,
    pub title: String,
    pub text: String,
    pub unit_price: Money,
    pub quantity: u32,
    pub condition: Condition,
}

/// What became of asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Made(Box<ActionRequest>),
    /// An equal one is there already; it is this one.
    Already(Box<ActionRequest>),
}

impl Asked {
    pub fn request(&self) -> &ActionRequest {
        match self {
            Self::Made(request) | Self::Already(request) => request,
        }
    }
}

/// The limits as an agent may read them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitsView {
    /// The person has a page to confirm on in this installation.
    pub confirms_here: bool,
    pub stopped: bool,
    pub limits: Option<Limits>,
    pub hide_values: bool,
    /// What was confirmed this month, in the currency of the limits.
    pub spent: i64,
    pub waiting: usize,
}

fn stopped(message: &str) -> EngineError {
    EngineError::coded(ErrorCode::RequestsStopped, message)
}

fn over(limit: Limit) -> EngineError {
    let message = match limit {
        Limit::NotSet => "the person has set no limits yet, or the first ones do not hold yet: nothing can be asked for",
        Limit::PerPurchase => "limit per_purchase: the total, in the currency of the limits, does not fit in one purchase",
        Limit::PerMonth => "limit per_month: the total does not fit in what is left of the month",
        Limit::Store => "limit store: the person lets nothing be asked for in this store",
        Limit::Seller => "limit seller: the person refuses this seller",
        Limit::Waiting => "limit waiting: three requests already wait for the person",
        Limit::PerDay => "limit per_day: each agent may ask for at most five requests a day",
    };
    EngineError::coded(ErrorCode::LimitExceeded, message)
}

/// The words of a question: plain text, short and without personal data.
fn plain_question(question: &str) -> Result<String, EngineError> {
    let question = question.trim();
    if question.is_empty()
        || question.chars().count() > MAX_QUESTION_CHARS
        || has_hidden_characters(question)
    {
        return Err(invalid(format!(
            "question is plain text of 1 to {MAX_QUESTION_CHARS} characters"
        )));
    }
    if let Some(kind) = personal_data(question) {
        return Err(EngineError::coded(
            ErrorCode::PersonalDataInText,
            format!("the question has personal data ({kind}); nothing was asked for"),
        ));
    }
    Ok(question.to_owned())
}

fn invalid(message: impl Into<String>) -> EngineError {
    EngineError::coded(ErrorCode::InvalidRequest, message)
}

/// The words of the agent beside the request: plain text and short.
fn plain_reason(reason: Option<&str>) -> Result<Option<String>, EngineError> {
    let Some(reason) = reason.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if reason.chars().count() > MAX_REASON_CHARS || has_hidden_characters(reason) {
        return Err(invalid(format!(
            "reason is plain text of at most {MAX_REASON_CHARS} characters"
        )));
    }
    Ok(Some(reason.to_owned()))
}

/// A price somebody pays in full; a bid, an instalment or "from" is not one.
fn is_whole_price(kind: PriceKind) -> bool {
    matches!(
        kind,
        PriceKind::Fixed | PriceKind::Pix | PriceKind::Card | PriceKind::Coupon
    )
}

fn new_request_id() -> Result<RequestId, EngineError> {
    RequestId::from_suffix(&ulid::Ulid::new().to_string()).map_err(EngineError::from)
}

impl Engine {
    /// Remembers what a tool gave to an agent, to be shown beside what it asks
    /// for next.
    pub fn agent_read(&self, principal: &Principal, item: ReadBefore) {
        let Some(token) = &principal.token_id else {
            return;
        };
        let mut read = self.desk.read.lock().unwrap_or_else(|e| e.into_inner());
        let items = read.entry(token.clone()).or_default();
        items.retain(|(_, known)| match (known, &item) {
            // Another page of one search is not another search.
            (ReadBefore::Search { query, .. }, ReadBefore::Search { query: now, .. }) => {
                query != now
            }
            _ => *known != item,
        });
        items.push_front((self.now(), item));
        items.truncate(READ_BEFORE_ITEMS);
    }

    /// A listing given to an agent, by whichever interface.
    pub fn agent_read_listing(&self, principal: &Principal, card: &ListingCard) {
        self.agent_read(
            principal,
            ReadBefore::Listing {
                id: card.listing_id.clone(),
                title: card.title.clone(),
            },
        );
    }

    /// The same for a page of the results of a search.
    pub async fn agent_read_search(&self, principal: &Principal, page: &SearchPage) {
        if principal.token_id.is_none() {
            return;
        }
        if let Ok(Some(run)) = self.repo.get_search_run(&page.search_id).await {
            let query = run.request.query;
            let offers = page.total;
            self.agent_read(principal, ReadBefore::Search { query, offers });
        }
    }

    fn read_before(&self, token: &TokenId) -> Vec<ReadBefore> {
        let since = self.now() - Duration::minutes(READ_BEFORE_MINUTES);
        let read = self.desk.read.lock().unwrap_or_else(|e| e.into_inner());
        read.get(token)
            .into_iter()
            .flatten()
            .filter(|(at, _)| *at >= since)
            .map(|(_, item)| item.clone())
            .collect()
    }

    /// The agent behind a call that asks. A person asks on the page.
    async fn asking_agent(
        &self,
        principal: &Principal,
        scope: Scope,
    ) -> Result<TokenRecord, EngineError> {
        principal.require(scope).map_err(EngineError::from)?;
        self.agent_of(principal)
            .await?
            .ok_or_else(|| EngineError::from(DomainError::Forbidden))
    }

    /// Asks the person to buy an offer. Nothing happens in the store.
    pub async fn request_purchase(
        &self,
        principal: &Principal,
        ask: PurchaseAsk,
    ) -> Result<Asked, EngineError> {
        let agent = self.asking_agent(principal, Scope::BuyRequest).await?;
        self.ask_purchase(principal, Some(&agent), ask, None).await
    }

    /// Asks the person to ask the seller a question about one offer. Nothing
    /// is sent to the store: the person copies the words and sends them there.
    pub async fn request_ask_question(
        &self,
        principal: &Principal,
        ask: QuestionAsk,
    ) -> Result<Asked, EngineError> {
        let agent = self.asking_agent(principal, Scope::AskRequest).await?;
        self.ask_question(principal, Some(&agent), ask).await
    }

    async fn ask_question(
        &self,
        principal: &Principal,
        agent: Option<&TokenRecord>,
        ask: QuestionAsk,
    ) -> Result<Asked, EngineError> {
        let question = plain_question(&ask.question)?;
        let reason = plain_reason(ask.reason.as_deref())?;
        let rules = self.rules(&principal.person_id).await?;
        self.may_be_asked(&rules, &principal.person_id, RequestKind::Ask, agent)
            .await?;
        let (detail, _) = self.read_again(principal, &ask.listing_id).await?;
        let card = &detail.card;
        if card.availability.is_gone() {
            return Err(EngineError::coded(
                ErrorCode::Conflict,
                "the store says that this offer is no longer available",
            ));
        }
        let (unit_price, price_kind) = match (&card.price, is_whole_price(card.price_kind)) {
            (Some(price), true) => (price.clone(), card.price_kind),
            _ => (
                Money::new(Currency::parse("BRL").map_err(EngineError::from)?, 0)
                    .map_err(EngineError::from)?,
                PriceKind::Unknown,
            ),
        };
        let content = RequestContent {
            store: card.source_id.clone(),
            store_name: self.store_name(&card.source_id),
            title: card.title.clone(),
            text: Some(question),
            url: Some(card.url.clone()),
            seller: card.seller.clone(),
            condition: card.condition,
            availability: card.availability,
            price_kind,
            unit_price,
            quantity: 1,
            shipping: card.shipping.clone(),
            variant: detail.variant_key.clone(),
            read_at: card.observed_at,
        };
        if way_of(&content.store, Act::Ask) == Way::Forbidden {
            return Err(EngineError::coded(
                ErrorCode::NotAllowedByStore,
                "the terms of this store do not allow it; the person does it in the store",
            ));
        }
        let read_before = agent.map_or_else(Vec::new, |agent| self.read_before(&agent.id));
        self.write_request(
            principal,
            agent,
            RequestKind::Ask,
            Some(ask.listing_id),
            RequestBody {
                content,
                before: None,
                reason,
                read_before,
            },
            None,
        )
        .await
    }

    pub(crate) async fn ask_purchase(
        &self,
        principal: &Principal,
        agent: Option<&TokenRecord>,
        ask: PurchaseAsk,
        again_after: Option<&RequestId>,
    ) -> Result<Asked, EngineError> {
        if !(1..=MAX_QUANTITY).contains(&ask.quantity) {
            return Err(invalid(format!("quantity is 1 to {MAX_QUANTITY}")));
        }
        let reason = plain_reason(ask.reason.as_deref())?;
        // Before any store is asked again.
        let rules = self.rules(&principal.person_id).await?;
        self.may_be_asked(&rules, &principal.person_id, RequestKind::Purchase, agent)
            .await?;
        // The page reads the price once more and says from when it is.
        let (detail, _) = self.read_again(principal, &ask.listing_id).await?;
        let content = self.content_of(&detail, ask.quantity, None)?;
        if way_of(&content.store, Act::Buy) == Way::Forbidden {
            return Err(EngineError::coded(
                ErrorCode::NotAllowedByStore,
                "the terms of this store do not allow it; the person does it in the store",
            ));
        }
        if content.is_gone() {
            return Err(EngineError::coded(
                ErrorCode::Conflict,
                "the store says that this offer is no longer available",
            ));
        }
        // An agent was given it with the contacts covered.
        let named = ask.variant.as_deref().map(cover_contacts);
        if named.is_some() && named != content.variant.as_deref().map(cover_contacts) {
            return Err(invalid(
                "variant is not the one of this listing; leave it out or use the one get_listing gives",
            ));
        }
        let read_before = agent.map_or_else(Vec::new, |agent| self.read_before(&agent.id));
        self.write_request(
            principal,
            agent,
            RequestKind::Purchase,
            Some(ask.listing_id),
            RequestBody {
                content,
                before: None,
                reason,
                read_before,
            },
            again_after,
        )
        .await
    }

    /// Asks the person to publish a listing. There is no tool for it, and
    /// without something connected that publishes it is refused.
    pub async fn request_publish(
        &self,
        principal: &Principal,
        ask: PublishAsk,
    ) -> Result<Asked, EngineError> {
        let agent = self.asking_agent(principal, Scope::SellRequest).await?;
        if self.config.action_runner.is_none()
            || way_of(&ask.store, Act::Advertise) == Way::Forbidden
        {
            return Err(EngineError::coded(
                ErrorCode::NotAllowedByStore,
                "nothing here publishes in this store; the person does it there",
            ));
        }
        let (title, text) = (ask.title.trim(), ask.text.trim());
        if title.is_empty()
            || title.chars().count() > 120
            || text.chars().count() > 5000
            || has_hidden_characters(title)
            || has_hidden_characters(text)
            || !(1..=MAX_QUANTITY).contains(&ask.quantity)
        {
            return Err(invalid(
                "a listing has a title of 1 to 120 characters, a plain text of at most 5000 and a quantity of 1 to 99",
            ));
        }
        if let Some(kind) = personal_data(title).or_else(|| personal_data(text)) {
            return Err(EngineError::coded(
                ErrorCode::PersonalDataInText,
                format!("the text has personal data ({kind}); nothing was asked for"),
            ));
        }
        let rules = self.rules(&principal.person_id).await?;
        self.may_be_asked(
            &rules,
            &principal.person_id,
            RequestKind::Publish,
            Some(&agent),
        )
        .await?;
        let content = RequestContent {
            store_name: self.store_name(&ask.store),
            store: ask.store,
            title: title.to_owned(),
            text: Some(text.to_owned()),
            url: None,
            seller: None,
            condition: ask.condition,
            availability: Availability::Unknown,
            price_kind: PriceKind::Fixed,
            unit_price: ask.unit_price,
            quantity: ask.quantity,
            shipping: None,
            variant: None,
            read_at: self.now(),
        };
        self.write_request(
            principal,
            Some(&agent),
            RequestKind::Publish,
            None,
            RequestBody {
                content,
                before: None,
                reason: None,
                read_before: self.read_before(&agent.id),
            },
            None,
        )
        .await
    }

    async fn write_request(
        &self,
        principal: &Principal,
        agent: Option<&TokenRecord>,
        kind: RequestKind,
        listing_id: Option<ListingId>,
        body: RequestBody,
        again_after: Option<&RequestId>,
    ) -> Result<Asked, EngineError> {
        let person = &principal.person_id;
        let content = &body.content;
        let what = listing_id
            .as_ref()
            .map_or(content.title.as_str(), ListingId::as_str);
        let now = self.now();
        let more = match kind {
            RequestKind::Ask => content
                .text
                .as_deref()
                .map(shopper_domain::normalize::matching_key)
                .unwrap_or_default(),
            _ => content.variant.clone().unwrap_or_default(),
        };
        let request = ActionRequest {
            id: new_request_id()?,
            person_id: person.clone(),
            kind,
            state: RequestState::Waiting,
            identity: ActionRequest::identity_of(kind, &content.store, what, &more),
            source_id: content.store.clone(),
            listing_id,
            total: content.total().map_err(EngineError::from)?,
            digest: content.digest().map_err(EngineError::from)?,
            agent_id: agent.map(|agent| agent.id.clone()),
            agent_name: agent.map(|agent| agent.label.clone()),
            created_at: now,
            expires_at: now + kind.lives_for(),
            decided_at: None,
            runs_at: None,
            finished_at: None,
            body: Some(body),
        };
        let _deciding = self.desk.deciding.lock().await;
        self.end_what_expired().await?;
        // An equal one is told before any limit: it is not a new request.
        let held = self
            .repo
            .held_request(person, &request.identity, again_after, now)
            .await
            .map_err(EngineError::from)?;
        if let Some(id) = held {
            let equal = self.request_of(person, &id).await?;
            return Ok(Asked::Already(Box::new(equal)));
        }
        if kind == RequestKind::Ask {
            let equal = self
                .repo
                .equal_requests(person, &request.identity)
                .await
                .map_err(EngineError::from)?;
            if equal >= MAX_EQUAL_QUESTIONS {
                return Err(EngineError::coded(
                    ErrorCode::LimitExceeded,
                    "the same question was already asked three times; nothing new was asked for",
                ));
            }
        }
        let rules = self.rules(person).await?;
        let limits = self.may_be_asked(&rules, person, kind, agent).await?;
        if let Some(agent) = agent {
            let since = limits.day_start(now);
            let made = self
                .repo
                .agent_requests_since(person, &agent.id, since)
                .await
                .map_err(EngineError::from)?;
            if made >= MAX_REQUESTS_PER_AGENT_DAY {
                return Err(over(Limit::PerDay));
            }
        }
        let spent = self.spent(person, limits, None).await?;
        let content = request.body.as_ref().map(|body| &body.content);
        if let Some(limit) = content.and_then(|content| limits.refuses(kind, content, spent)) {
            return Err(over(limit));
        }
        if self.waiting_of(person).await?.len() >= MAX_WAITING {
            return Err(over(Limit::Waiting));
        }
        let equal = self
            .repo
            .insert_request(&request, again_after, now)
            .await
            .map_err(EngineError::from)?;
        if let Some(id) = equal {
            let equal = self.request_of(person, &id).await?;
            return Ok(Asked::Already(Box::new(equal)));
        }
        self.note(&request, agent, "request.create", "waiting")
            .await;
        Ok(Asked::Made(Box::new(request)))
    }

    /// Whether the person lets this be asked of them now, and by which limits.
    async fn may_be_asked<'a>(
        &self,
        rules: &'a RequestRules,
        person: &PersonId,
        kind: RequestKind,
        agent: Option<&TokenRecord>,
    ) -> Result<&'a Limits, EngineError> {
        if !self.config.person_confirms {
            return Err(EngineError::coded(
                ErrorCode::UnsupportedOperation,
                "this installation has no page where a person paapeOS vouches for confirms, so nothing can be asked for",
            ));
        }
        if rules.stopped_at.is_some() {
            return Err(stopped("the person stopped every request"));
        }
        let now = self.now();
        let limits = rules.limits_at(now).ok_or_else(|| over(Limit::NotSet))?;
        // The hours and the refusals are about agents, not about the person.
        if agent.is_some() {
            if !limits.open_at(now) {
                return Err(EngineError::coded(
                    ErrorCode::OutsideHours,
                    "the person takes no requests at this hour",
                ));
            }
            let last = self
                .repo
                .last_answers(person, kind, REFUSALS_IN_A_ROW as u16)
                .await
                .map_err(EngineError::from)?;
            let refused = last.len() == REFUSALS_IN_A_ROW
                && last
                    .iter()
                    .all(|(state, _)| *state == RequestState::Refused)
                && last
                    .first()
                    .is_some_and(|(_, at)| now - *at < Duration::hours(24));
            if refused {
                return Err(stopped(
                    "the person refused the last three requests of this kind; no agent asks for it for a day",
                ));
            }
        }
        Ok(limits)
    }

    pub(crate) async fn rules(&self, person: &PersonId) -> Result<RequestRules, EngineError> {
        self.repo
            .request_rules(person)
            .await
            .map_err(EngineError::from)
    }

    pub(crate) async fn spent(
        &self,
        person: &PersonId,
        limits: &Limits,
        without: Option<&RequestId>,
    ) -> Result<i64, EngineError> {
        self.repo
            .confirmed_total(person, limits.month_start(self.now()), without)
            .await
            .map_err(EngineError::from)
    }

    pub(crate) async fn waiting_of(
        &self,
        person: &PersonId,
    ) -> Result<Vec<ActionRequest>, EngineError> {
        self.repo
            .requests(person, &RequestState::WAITS, 100)
            .await
            .map_err(EngineError::from)
    }

    pub(crate) async fn request_of(
        &self,
        person: &PersonId,
        id: &RequestId,
    ) -> Result<ActionRequest, EngineError> {
        self.repo
            .request(person, id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "request not found"))
    }

    /// One line in the history of the person of a request. `agent` is who did
    /// it, not who asked for the request.
    pub(crate) async fn note(
        &self,
        request: &ActionRequest,
        agent: Option<&TokenRecord>,
        operation: &str,
        result: &str,
    ) {
        self.record(Fact {
            person: &request.person_id,
            agent: agent.map(|agent| agent.label.as_str()),
            operation,
            target: Some(request.id.as_str()),
            source: Some(&request.source_id),
            result,
        })
        .await;
    }

    /// Ends what waited too long. Each one is a line in its history.
    pub async fn end_what_expired(&self) -> Result<(), EngineError> {
        let expired = self
            .repo
            .expire_requests(self.now())
            .await
            .map_err(EngineError::from)?;
        for request in &expired {
            self.note(request, None, "request.expire", "expired").await;
        }
        Ok(())
    }

    pub(crate) fn store_name(&self, id: &SourceId) -> String {
        self.registry
            .descriptor(id)
            .map(|descriptor| descriptor.name)
            .or_else(|| crate::sources::catalog_entry(id.as_str()).map(|entry| entry.name.clone()))
            .unwrap_or_else(|| id.to_string())
    }

    /// The listing as the store shows it now, and whether it could be asked.
    /// A listing read by a device is never read again here: only a search of
    /// the person starts a device.
    async fn read_again(
        &self,
        principal: &Principal,
        id: &ListingId,
    ) -> Result<(ListingDetail, bool), EngineError> {
        let mut known = self.get_listing(principal, id).await?;
        let read = tokio::time::timeout(READ_AGAIN, self.refresh_listing(principal, id)).await;
        Ok(match read {
            Ok(Ok(detail)) => (detail, true),
            Ok(Err(error)) => match error.code() {
                // Read a moment ago.
                ErrorCode::TooManyRequests => {
                    let answered = !known.card.stale;
                    (known, answered)
                }
                ErrorCode::NotFoundConfirmed => {
                    known.card.availability = Availability::Removed;
                    (known, true)
                }
                _ => (known, false),
            },
            Err(_) => (known, false),
        })
    }

    /// What a listing says, as it goes into a request. An offer that is gone
    /// may have lost its price: then the one it had stays.
    fn content_of(
        &self,
        detail: &ListingDetail,
        quantity: u32,
        before: Option<&RequestContent>,
    ) -> Result<RequestContent, EngineError> {
        let card = &detail.card;
        let (unit_price, price_kind) = match (&card.price, before) {
            (Some(price), _) if is_whole_price(card.price_kind) => {
                (price.clone(), card.price_kind)
            }
            (_, Some(before)) if card.availability.is_gone() => {
                (before.unit_price.clone(), before.price_kind)
            }
            _ => {
                return Err(invalid(
                    "this offer has no whole price: a bid, an instalment or a price from which it starts cannot be asked for",
                ))
            }
        };
        Ok(RequestContent {
            store: card.source_id.clone(),
            store_name: self.store_name(&card.source_id),
            title: card.title.clone(),
            text: None,
            url: Some(card.url.clone()),
            seller: card.seller.clone(),
            condition: card.condition,
            availability: card.availability,
            price_kind,
            unit_price,
            quantity,
            shipping: card.shipping.clone(),
            variant: detail.variant_key.clone(),
            read_at: card.observed_at,
        })
    }

    // ---- what an agent reads of the requests -------------------------------

    /// The requests made to the person, newest first.
    pub async fn list_requests(
        &self,
        principal: &Principal,
        states: &[RequestState],
    ) -> Result<Vec<ActionRequest>, EngineError> {
        principal
            .require(Scope::RequestsRead)
            .map_err(EngineError::from)?;
        self.end_what_expired().await?;
        self.repo
            .requests(&principal.person_id, states, 500)
            .await
            .map_err(EngineError::from)
    }

    pub async fn get_request(
        &self,
        principal: &Principal,
        id: &RequestId,
    ) -> Result<ActionRequest, EngineError> {
        principal
            .require(Scope::RequestsRead)
            .map_err(EngineError::from)?;
        self.end_what_expired().await?;
        self.request_of(&principal.person_id, id).await
    }

    /// Takes back a request that still waits. Only the agent that asked does:
    /// what another one or the person asked for is not its to end.
    pub async fn cancel_request(
        &self,
        principal: &Principal,
        id: &RequestId,
    ) -> Result<ActionRequest, EngineError> {
        let request = self.request_of(&principal.person_id, id).await?;
        let agent = self.asking_agent(principal, request.kind.scope()).await?;
        if request.agent_id.as_ref() != Some(&agent.id) {
            return Err(EngineError::coded(
                ErrorCode::Forbidden,
                "only the agent that asked takes a request back; the person refuses it on the page",
            ));
        }
        self.end_what_expired().await?;
        let _deciding = self.desk.deciding.lock().await;
        let end = request.ended(RequestState::Cancelled, self.now());
        let moved = request.state.waits()
            && self
                .repo
                .move_request(&end, &RequestState::WAITS, &request.digest)
                .await
                .map_err(EngineError::from)?;
        if !moved {
            return Err(EngineError::coded(
                ErrorCode::Conflict,
                "this request no longer waits for the person; read it to see how it stands",
            ));
        }
        self.note(&end, Some(&agent), "request.cancel", "cancelled")
            .await;
        // A purchase taken back is not asked again in the same day: that
        // would send the person another notice for the same thing.
        if request.kind == RequestKind::Purchase {
            self.repo
                .hold_request(
                    &principal.person_id,
                    &end.id,
                    self.now() + Duration::days(1),
                )
                .await
                .map_err(EngineError::from)?;
        }
        Ok(end)
    }

    pub async fn limits_view(&self, principal: &Principal) -> Result<LimitsView, EngineError> {
        principal
            .require(Scope::RequestsRead)
            .map_err(EngineError::from)?;
        self.end_what_expired().await?;
        let person = &principal.person_id;
        let rules = self.rules(person).await?;
        let limits = rules.limits_at(self.now()).cloned();
        let spent = match &limits {
            Some(limits) => self.spent(person, limits, None).await?,
            None => 0,
        };
        Ok(LimitsView {
            confirms_here: self.config.person_confirms,
            stopped: rules.stopped_at.is_some(),
            limits,
            hide_values: rules.hide_values,
            spent,
            waiting: self.waiting_of(person).await?.len(),
        })
    }

    // ---- what acts by itself after the yes ----------------------------------

    /// Runs what was confirmed and whose minute is over. In this release
    /// nothing is connected that could, so there is nothing to run.
    pub async fn run_confirmed_requests(&self) -> Result<usize, EngineError> {
        let Some(runner) = self.config.action_runner.clone() else {
            return Ok(0);
        };
        let mut ran = 0;
        let due = self
            .repo
            .due_requests(self.now())
            .await
            .map_err(EngineError::from)?;
        for request in due {
            let running = request.moved(RequestState::Running);
            let mine = self
                .repo
                .move_request(&running, &[RequestState::Confirmed], &request.digest)
                .await
                .map_err(EngineError::from)?;
            // Taken back in the last moment.
            if !mine {
                continue;
            }
            self.note(&running, None, "request.run", "running").await;
            let state = match runner.run(&running).await {
                Ran::Done => RequestState::Done,
                Ran::Failed => RequestState::Failed,
                Ran::Uncertain => RequestState::Uncertain,
            };
            self.settle(&running, state).await?;
            ran += 1;
        }
        Ok(ran)
    }

    /// What was running when the program stopped: whether the store did it is
    /// not known, and it is not done again. Asked once, as the program starts.
    pub async fn settle_cut_requests(&self) -> Result<usize, EngineError> {
        let cut = self
            .repo
            .running_requests()
            .await
            .map_err(EngineError::from)?;
        for request in &cut {
            self.settle(request, RequestState::Uncertain).await?;
        }
        Ok(cut.len())
    }

    async fn settle(
        &self,
        running: &ActionRequest,
        state: RequestState,
    ) -> Result<(), EngineError> {
        let end = running.ended(state, self.now());
        self.repo
            .move_request(&end, &[RequestState::Running], &running.digest)
            .await
            .map_err(EngineError::from)?;
        self.note(&end, None, "request.end", state.as_str()).await;
        Ok(())
    }
}
