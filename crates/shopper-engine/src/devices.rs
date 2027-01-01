//! Android devices of a person as sources: pairing, their state, the work
//! they take and what they report. The device calls the shop and never the
//! other way round.

mod queue;
mod search;

use std::collections::BTreeMap;
use std::time::Duration;

use base64::Engine as _;
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::device_terms::{StoreConsent, StoreTerms};
use shopper_domain::devices::{
    device_name, person_scope, AppState, DeviceRecord, LastSearch, Need, PairRequest, Paired,
    ReadOffer, Report, ReportReply, Stage, Task, Turn, TurnReply, MAX_OFFERS_PER_REPORT,
    MAX_PICTURE_BYTES, PICTURE_PATH, PROTOCOL, STATED_OFFICIAL,
};
use shopper_domain::search::ListingCard;
use shopper_domain::{
    DeviceId, ErrorCode, JobId, ListingId, PersonId, PictureId, SourceError, SourceId, ValidatedUrl,
};
use time::OffsetDateTime;

pub(crate) use queue::{Devices, Standing};
pub(crate) use search::run_on_device;

use crate::auth::hash_token;
use crate::error::EngineError;
use crate::Engine;

/// How long a device waits for work in one call.
const TURN_WAIT: Duration = Duration::from_secs(25);
const CODE_SECONDS: i64 = 600;
const PICTURE_DAYS: i64 = 3;
const DEVICES_PER_PERSON: usize = 20;
/// How many offers of a search have their link read without being asked.
const LINKS_PER_SEARCH: u8 = 6;
/// No 0, O, 1, I, L or U: the code is read from a page and typed.
const CODE_LETTERS: &[u8; 30] = b"23456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The code a person types once in the program beside the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingCode {
    pub code: String,
    pub expires_at: OffsetDateTime,
}

/// A device as its owner sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceView {
    pub id: DeviceId,
    pub name: String,
    pub online: bool,
    /// The words it is searching now.
    pub busy: Option<String>,
    pub need: Option<Need>,
    pub apps: Vec<AppState>,
    pub last_seen_at: Option<OffsetDateTime>,
    pub last_search: Option<LastSearch>,
}

/// A store the devices of a person know, and what the person decided on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceStore {
    pub app: SourceId,
    pub name: String,
    pub proven: bool,
    /// Without them there is nothing to say yes to.
    pub terms: Option<&'static StoreTerms>,
    pub consent: Option<StoreConsent>,
    /// The device to look at when something stopped the store.
    pub stopped_on: Option<String>,
}

/// Who asked for a search. The devices answer only a person at the page:
/// never a monitor, a tool of an agent or a program with a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asker {
    Person,
    Program,
}

/// What became of asking a device for the link of one offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkOutcome {
    Known,
    /// Still being read; the page shows it when it comes.
    Waiting,
    Unavailable,
}

fn random<const N: usize>() -> Result<[u8; N], EngineError> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|_| {
        EngineError::coded(
            ErrorCode::InternalError,
            "the operating system random source is unavailable",
        )
    })?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn pairing_letters() -> Result<String, EngineError> {
    let mut code = String::new();
    while code.len() < 8 {
        for byte in random::<16>()? {
            // Bytes past the last whole turn would favour some letters.
            if code.len() < 8 && byte < 240 {
                code.push(char::from(CODE_LETTERS[usize::from(byte) % 30]));
            }
        }
    }
    Ok(code)
}

/// The code as typed: any case, with or without the dash.
fn plain_code(raw: &str) -> String {
    raw.chars()
        .filter(char::is_ascii_alphanumeric)
        .take(16)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn ulid(prefix: &str) -> String {
    format!(
        "{prefix}{}",
        ulid::Ulid::new().to_string().to_ascii_lowercase()
    )
}

fn unknown_device() -> EngineError {
    EngineError::coded(ErrorCode::Unauthorized, "this device is not paired")
}

fn old_program() -> EngineError {
    EngineError::coded(
        ErrorCode::InvalidRequest,
        "the program of the device and the shop have different versions; update the program",
    )
}

impl Engine {
    // ---- pairing ---------------------------------------------------------

    /// A new code for this person; the one before stops working.
    pub fn new_pairing_code(&self, principal: &Principal) -> Result<PairingCode, EngineError> {
        principal
            .require(Scope::AccountsManage)
            .map_err(EngineError::from)?;
        let code = PairingCode {
            code: pairing_letters()?,
            expires_at: self.now() + time::Duration::seconds(CODE_SECONDS),
        };
        self.devices.offer_code(&principal.person_id, code.clone());
        Ok(code)
    }

    pub fn pairing_code(&self, principal: &Principal) -> Option<PairingCode> {
        self.devices.code_of(&principal.person_id, self.now())
    }

    /// Spends a code. The token is told only here.
    pub async fn pair_device(&self, request: &PairRequest) -> Result<Paired, EngineError> {
        if request.protocol != PROTOCOL {
            return Err(old_program());
        }
        let name = device_name(&request.name).map_err(EngineError::from)?;
        let now = self.now();
        let person = self.devices.spend_code(&plain_code(&request.code), now)?;
        if self.devices.count(&person) >= DEVICES_PER_PERSON {
            return Err(EngineError::coded(
                ErrorCode::Conflict,
                "this person already has the most devices allowed; remove one first",
            ));
        }
        let token = format!("dvt_{}", hex(&random::<32>()?));
        let record = DeviceRecord {
            id: DeviceId::parse(ulid(DeviceId::PREFIX)).map_err(EngineError::from)?,
            person_id: person,
            name,
            token_hash: hash_token(&token),
            paired_at: now,
            last_seen_at: Some(now),
            apps: Vec::new(),
            last_search: None,
        };
        self.repo
            .create_device(&record)
            .await
            .map_err(EngineError::from)?;
        let device_id = record.id.clone();
        self.devices.add(record);
        Ok(Paired { device_id, token })
    }

    pub fn devices_of(&self, principal: &Principal) -> Vec<DeviceView> {
        self.devices.views(&principal.person_id, self.now())
    }

    /// Takes a device away: its token stops working at once and what it was
    /// doing goes to another one.
    pub async fn remove_device(
        &self,
        principal: &Principal,
        id: &DeviceId,
    ) -> Result<bool, EngineError> {
        principal
            .require(Scope::AccountsManage)
            .map_err(EngineError::from)?;
        let removed = self
            .repo
            .delete_device(&principal.person_id, id)
            .await
            .map_err(EngineError::from)?;
        if removed {
            self.devices.remove(id, self.now());
        }
        Ok(removed)
    }

    // ---- the yes for each store --------------------------------------------

    fn terms_of(&self, app: &SourceId) -> Option<&'static StoreTerms> {
        let terms = self.config.device_terms;
        terms.iter().find(|terms| terms.app == app.as_str())
    }

    /// The stores the devices of this person know, and those already decided.
    pub fn device_stores(&self, principal: &Principal) -> Vec<DeviceStore> {
        let devices = self.devices_of(principal);
        let mut stores: BTreeMap<SourceId, (String, bool)> = BTreeMap::new();
        for state in devices.iter().flat_map(|device| &device.apps) {
            if state.need != Some(Need::AppMissing) {
                stores.insert(state.app.clone(), (state.name.clone(), state.proven));
            }
        }
        for consent in self.devices.consents(&principal.person_id) {
            // Its device may be gone; the yes can still be taken back.
            let name = self.registry.descriptor(&consent.app).map(|d| d.name);
            stores
                .entry(consent.app.clone())
                .or_insert_with(|| (name.unwrap_or_else(|| consent.app.to_string()), true));
        }
        stores
            .into_iter()
            .map(|(app, (name, proven))| {
                let consent = self.devices.consent(&principal.person_id, &app);
                let stop = consent.as_ref().and_then(|consent| consent.stop.as_ref());
                DeviceStore {
                    name,
                    proven,
                    terms: self.terms_of(&app),
                    stopped_on: stop.and_then(|stop| {
                        let device = devices.iter().find(|d| d.id == stop.device_id)?;
                        Some(device.name.clone())
                    }),
                    consent,
                    app,
                }
            })
            .collect()
    }

    /// The person who owns the account says yes to one store, having seen the
    /// terms read on `terms_read_on`.
    pub async fn allow_store(
        &self,
        principal: &Principal,
        app: &SourceId,
        terms_read_on: &str,
    ) -> Result<(), EngineError> {
        principal
            .require(Scope::AccountsManage)
            .map_err(EngineError::from)?;
        let known = self.device_stores(principal);
        if !known.iter().any(|store| store.app == *app && store.proven) {
            return Err(EngineError::coded(
                ErrorCode::UnsupportedOperation,
                "no device of this person reads this store",
            ));
        }
        if self.terms_of(app).map(|terms| terms.read_on) != Some(terms_read_on) {
            return Err(EngineError::coded(
                ErrorCode::Conflict,
                "the terms shown are not the ones known now; read them again",
            ));
        }
        let consent = StoreConsent {
            person_id: principal.person_id.clone(),
            app: app.clone(),
            terms_read_on: terms_read_on.to_owned(),
            given_at: self.now(),
            stop: None,
        };
        self.repo
            .put_consent(&consent)
            .await
            .map_err(EngineError::from)?;
        self.devices.allow(consent);
        self.audit_account(principal, "device.allow", app.as_str(), "ok")
            .await;
        Ok(())
    }

    /// Takes the yes back: what is being read stops at once.
    pub async fn withdraw_store(
        &self,
        principal: &Principal,
        app: &SourceId,
    ) -> Result<bool, EngineError> {
        principal
            .require(Scope::AccountsManage)
            .map_err(EngineError::from)?;
        let stopped = SourceError::new(ErrorCode::PolicyBlocked, "Você desligou esta loja.");
        self.devices.withdraw(&principal.person_id, app, &stopped);
        let held = self
            .repo
            .delete_consent(&principal.person_id, app)
            .await
            .map_err(EngineError::from)?;
        if held {
            self.audit_account(principal, "device.withdraw", app.as_str(), "ok")
                .await;
        }
        Ok(held)
    }

    /// The person solved on the device what had stopped the store.
    pub async fn resume_store(
        &self,
        principal: &Principal,
        app: &SourceId,
    ) -> Result<bool, EngineError> {
        principal
            .require(Scope::AccountsManage)
            .map_err(EngineError::from)?;
        let Some(mut consent) = self
            .devices
            .consent(&principal.person_id, app)
            .filter(|consent| consent.stop.is_some())
        else {
            return Ok(false);
        };
        consent.stop = None;
        let stands = self
            .repo
            .set_consent_stop(&consent)
            .await
            .map_err(EngineError::from)?;
        if !stands || !self.devices.resume(&principal.person_id, app) {
            return Ok(false);
        }
        self.audit_account(principal, "device.resume", app.as_str(), "ok")
            .await;
        Ok(true)
    }

    // ---- what the device calls --------------------------------------------

    /// The device tells how it is and waits a while for work.
    pub async fn device_turn(&self, token: &str, turn: Turn) -> Result<TurnReply, EngineError> {
        if turn.protocol != PROTOCOL {
            return Err(old_program());
        }
        let (id, to_save) = self
            .devices
            .arrive(&hash_token(token), turn, self.now())
            .ok_or_else(unknown_device)?;
        if let Some(record) = to_save {
            self.repo
                .update_device(&record)
                .await
                .map_err(EngineError::from)?;
        }
        let until = tokio::time::Instant::now() + TURN_WAIT;
        loop {
            let woken = self.devices.changed.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            if !self.devices.has(&id) {
                return Err(unknown_device());
            }
            if let Some(work) = self.devices.give(&id, self.now()) {
                return Ok(TurnReply { work: Some(work) });
            }
            tokio::select! {
                () = &mut woken => {}
                () = tokio::time::sleep_until(until) => return Ok(TurnReply { work: None }),
            }
        }
    }

    /// Takes in what a device read. The reply tells it whether to go on.
    pub async fn device_report(
        &self,
        token: &str,
        job: &JobId,
        report: Report,
    ) -> Result<ReportReply, EngineError> {
        let now = self.now();
        let Some(held) = self.devices.hear(&hash_token(token), job, now) else {
            return Err(unknown_device());
        };
        let stop = ReportReply {
            go_on: false,
            known: Vec::new(),
        };
        let Some(work) = held else {
            return Ok(stop);
        };
        let mut read = Vec::new();
        let mut known = Vec::new();
        for offer in report.offers.iter().take(MAX_OFFERS_PER_REPORT) {
            match self.keep_offer(&work, offer, now).await {
                Ok((card, exact)) => {
                    if exact {
                        known.push(offer.key);
                    }
                    read.push((offer.key, card));
                }
                Err(error) => {
                    tracing::warn!(app = %work.app, code = ?error.code(), "an offer of a device was refused");
                }
            }
        }
        self.devices.take_offers(job, read);
        for link in &report.links {
            let Some(listing) = self.devices.listing_of(job, link.key) else {
                continue;
            };
            if let Some(url) = self.allowed_link(&work.app, &link.url) {
                self.repo
                    .set_listing_link(&listing, &url)
                    .await
                    .map_err(EngineError::from)?;
            }
        }
        let queue::Advance {
            go_on,
            device,
            consent,
        } = self.devices.advance(job, &report, now);
        if let Some(consent) = consent {
            self.repo
                .set_consent_stop(&consent)
                .await
                .map_err(EngineError::from)?;
            if consent.stop.is_some() {
                if let Err(error) = self.pause_watches_for(&work.person, &work.app).await {
                    tracing::warn!(%error, "the monitors of a stopped store could not be paused");
                }
            }
        }
        if let Some(record) = device {
            self.repo
                .update_device(&record)
                .await
                .map_err(EngineError::from)?;
        }
        Ok(ReportReply { go_on, known })
    }

    /// A link is kept only when it is of the store itself.
    fn allowed_link(&self, app: &SourceId, url: &str) -> Option<ValidatedUrl> {
        let url = ValidatedUrl::parse(url).ok()?;
        let descriptor = self.registry.descriptor(app)?;
        (url.scheme() == "https" && descriptor.host_allowed(&url.host()?)).then_some(url)
    }

    async fn keep_offer(
        &self,
        work: &queue::Held,
        offer: &ReadOffer,
        now: OffsetDateTime,
    ) -> Result<(ListingCard, bool), EngineError> {
        let refused = |what: &str| EngineError::coded(ErrorCode::InvalidListing, what);
        if self.allowed_link(&work.app, &offer.search_url).is_none() {
            return Err(refused("the address is not of the store"));
        }
        let hash = |identity: &str| format!("app{}", &hash_token(identity)[..32]);
        let from = format!("Aplicativo no aparelho {}", work.device_name);
        let scope = person_scope(&work.person);
        let plain = offer
            .draft(hash, &from, None, None)
            .map_err(EngineError::Source)?;
        let exact = self.link_known(&work.app, &scope, &plain.native_id).await?;
        let picture = match &offer.picture {
            Some(text) => self.keep_picture(&work.person, text, now).await?,
            None => None,
        };
        let is_exact = exact.is_some();
        let draft = offer
            .draft(hash, &from, exact, picture)
            .map_err(EngineError::Source)?;
        let recorded = self
            .repo
            .record_listing(
                &work.app,
                &scope,
                &draft,
                now,
                &format!("{}-android@{PROTOCOL}", work.app),
            )
            .await
            .map_err(EngineError::from)?;
        Ok((recorded.card, is_exact))
    }

    /// The link of this same offer, when an earlier search already read it.
    async fn link_known(
        &self,
        app: &SourceId,
        scope: &str,
        native_id: &str,
    ) -> Result<Option<ValidatedUrl>, EngineError> {
        let Some(id) = self
            .repo
            .find_listing(app, scope, native_id)
            .await
            .map_err(EngineError::from)?
        else {
            return Ok(None);
        };
        let card = self
            .repo
            .get_listing_card(&id)
            .await
            .map_err(EngineError::from)?;
        Ok(card
            .filter(|card| !only_searches(card))
            .map(|card| card.url))
    }

    /// Keeps a small JPEG for a few days; anything else is left out.
    async fn keep_picture(
        &self,
        person: &PersonId,
        text: &str,
        now: OffsetDateTime,
    ) -> Result<Option<ValidatedUrl>, EngineError> {
        let Some(base) = &self.config.public_url else {
            return Ok(None);
        };
        if text.len() > MAX_PICTURE_BYTES * 4 / 3 + 4 {
            return Ok(None);
        }
        let Ok(jpeg) = base64::engine::general_purpose::STANDARD.decode(text) else {
            return Ok(None);
        };
        if !jpeg.starts_with(&[0xff, 0xd8, 0xff]) {
            return Ok(None);
        }
        let id = PictureId::parse(ulid(PictureId::PREFIX)).map_err(EngineError::from)?;
        let expires = now + time::Duration::days(PICTURE_DAYS);
        self.repo
            .put_picture(&id, person, &jpeg, now, expires)
            .await
            .map_err(EngineError::from)?;
        Ok(ValidatedUrl::parse(&format!("{}{PICTURE_PATH}{id}", base.trim_end_matches('/'))).ok())
    }

    /// A picture of the person's own devices.
    pub async fn device_picture(
        &self,
        principal: &Principal,
        id: &PictureId,
    ) -> Result<Vec<u8>, EngineError> {
        self.repo
            .picture(&principal.person_id, id, self.now())
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "picture not found"))
    }

    // ---- listings only one person may see ---------------------------------

    /// Refuses a listing read by a device of someone else, as if it did not
    /// exist.
    pub(crate) async fn require_visible(
        &self,
        person: &PersonId,
        id: &ListingId,
    ) -> Result<(), EngineError> {
        let scope = self
            .repo
            .listing_scope(id)
            .await
            .map_err(EngineError::from)?;
        match scope {
            Some(scope) if scope == "public" || scope == person_scope(person) => Ok(()),
            _ => Err(EngineError::coded(ErrorCode::NotFound, "listing not found")),
        }
    }

    /// True when a listing came from a device: its store cannot be asked
    /// about it in any other way.
    pub async fn read_by_device(&self, id: &ListingId) -> bool {
        matches!(self.repo.listing_scope(id).await, Ok(Some(scope)) if scope != "public")
    }

    /// Asks a device for the link of an offer it showed, and waits for it.
    pub async fn read_link(
        &self,
        principal: &Principal,
        id: &ListingId,
        wait: Duration,
    ) -> Result<LinkOutcome, EngineError> {
        let card = self.get_listing(principal, id).await?.card;
        if !only_searches(&card) {
            return Ok(LinkOutcome::Known);
        }
        if !self.read_by_device(id).await
            || !matches!(
                self.device_standing(&principal.person_id, &card.source_id),
                Some(Standing::Ready)
            )
        {
            return Ok(LinkOutcome::Unavailable);
        }
        let task = Task::Link {
            title: card.title.clone(),
            price: card.price.clone(),
            store: card.stated.get(STATED_OFFICIAL).cloned(),
        };
        let mut view = self.devices.open(
            &principal.person_id,
            &card.source_id,
            task,
            Some(id.clone()),
            self.now(),
        );
        let ended = async {
            loop {
                let done = {
                    let now = view.borrow_and_update();
                    now.stage == Stage::Done || now.error.is_some()
                };
                if done || view.changed().await.is_err() {
                    break;
                }
            }
        };
        if tokio::time::timeout(wait, ended).await.is_err() {
            return Ok(LinkOutcome::Waiting);
        }
        let card = self.get_listing(principal, id).await?.card;
        Ok(if only_searches(&card) {
            LinkOutcome::Unavailable
        } else {
            LinkOutcome::Known
        })
    }

    // ---- what the rest of the engine asks ----------------------------------

    pub(crate) fn device_standing(&self, person: &PersonId, app: &SourceId) -> Option<Standing> {
        self.devices.standing(person, app, self.now())
    }

    pub(crate) fn search_task(words: &str) -> Task {
        Task::Search {
            words: words.to_owned(),
            links: LINKS_PER_SEARCH,
        }
    }
}

/// The address of this card opens a search for its title, not the offer.
pub fn only_searches(card: &ListingCard) -> bool {
    card.stated
        .contains_key(shopper_domain::devices::STATED_LINK)
}

impl Standing {
    /// Why no device can search now.
    pub(crate) fn error(&self, app: &str) -> Option<SourceError> {
        match self {
            Self::Ready => None,
            Self::Needs(need) => Some(need.error(app)),
            Self::Away(name) => Some(SourceError::new(
                ErrorCode::UpstreamUnavailable,
                format!("O aparelho {name} está desligado ou sem conexão. Ligue-o ou confira o programa dele."),
            )),
        }
    }
}
