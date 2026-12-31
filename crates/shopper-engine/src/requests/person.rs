//! What only a person does: say yes or no, set the limits, stop everything and
//! make the token of an agent. Every function takes a [`PersonAtPage`], which
//! only the web interface makes, and only of somebody paapeOS vouched for in
//! that same request. A token, of whatever kind, is not one.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use shopper_domain::auth::{Principal, Scope, TokenKind, TokenRecord};
use shopper_domain::requests::{
    ActionRequest, Change, ConfirmationCode, Limit, Limits, RequestBody, RequestContent,
    RequestKind, RequestRules, RequestState, TAKE_BACK_SECONDS,
};
use shopper_domain::{ErrorCode, Money, PersonId, RequestId, TokenId};
use time::{Duration, OffsetDateTime};

use super::{Asked, PurchaseAsk};
use crate::activity::Fact;
use crate::error::EngineError;
use crate::Engine;

/// A button that answers sooner than this was pressed for something else.
pub const FIRST_SECOND: Duration = Duration::SECOND;
/// How long wider limits wait before they hold.
pub const WIDER_AFTER: Duration = Duration::HOUR;
const CODE_CHARS: std::ops::RangeInclusive<usize> = 6..=64;
const CODE_MISSES: u32 = 5;
const CODE_CLOSED: Duration = Duration::HOUR;

/// A person paapeOS vouched for, looking at a page of this server.
#[derive(Debug, Clone)]
pub struct PersonAtPage {
    principal: Principal,
    name: String,
}

impl PersonAtPage {
    /// Only for the web interface, about the request it is answering.
    pub fn vouched(principal: Principal, name: String) -> Self {
        Self { principal, name }
    }

    pub fn id(&self) -> &PersonId {
        &self.principal.person_id
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Why the code did not prove the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeProblem {
    /// No code was chosen yet.
    NotSet,
    Wrong,
    /// Too many wrong ones.
    ClosedUntil(OffsetDateTime),
    /// A new code of fewer than 6 or more than 64 characters.
    Unfit,
}

/// A request as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestPage {
    pub request: ActionRequest,
    /// The offer as the store shows it now, when it could be asked.
    pub now: Option<RequestContent>,
    /// What changed since it was asked for.
    pub changes: Vec<Change>,
    /// The limit it does not fit in now.
    pub limit: Option<Limit>,
    pub stopped: bool,
}

/// The yes of a person: to what they saw, when they saw it.
#[derive(Debug, Clone, Default)]
pub struct Yes {
    pub digest: String,
    pub shown_at: Option<OffsetDateTime>,
    /// Typed again, for what acts by itself.
    pub price: Option<Money>,
    pub code: String,
}

/// What a yes led to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The link to the offer is on the page of the request.
    Opened,
    /// It runs in a minute, unless it is taken back.
    Started,
    /// It is not what the person saw any more; the page shows what is new.
    Changed,
    /// Nothing is sold there now.
    Gone,
    TooSoon,
    WrongPrice,
    Code(CodeProblem),
    Limit(Limit),
    Stopped,
    /// It was answered, taken back or expired before.
    NotWaiting,
}

/// What became of new limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitsSet {
    Now,
    /// The narrower part holds; the rest does from this moment on.
    From(OffsetDateTime),
    Code(CodeProblem),
}

fn seal(code: &str) -> Result<String, EngineError> {
    let failed = || EngineError::coded(ErrorCode::InternalError, "the code could not be sealed");
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|_| failed())?;
    let salt = SaltString::encode_b64(&salt).map_err(|_| failed())?;
    Argon2::default()
        .hash_password(code.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| failed())
}

fn opens(hash: &str, code: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|hash| {
        Argon2::default()
            .verify_password(code.as_bytes(), &hash)
            .is_ok()
    })
}

/// Argon2 is slow on purpose; it does not hold the others up.
async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, EngineError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| EngineError::coded(ErrorCode::InternalError, "the code could not be checked"))
}

impl Engine {
    // ---- the requests --------------------------------------------------------

    /// How many requests wait for a person. It says nothing about them.
    pub async fn waiting_count(&self, person: &PersonId) -> Result<usize, EngineError> {
        self.end_what_expired().await?;
        Ok(self.waiting_of(person).await?.len())
    }

    /// The requests that wait, for the notice of paapeOS: only their ids.
    pub async fn waiting_ids(&self, person: &PersonId) -> Result<Vec<RequestId>, EngineError> {
        self.end_what_expired().await?;
        let waiting = self.waiting_of(person).await?;
        Ok(waiting.into_iter().map(|request| request.id).collect())
    }

    /// What waits, with the oldest request of the same thing as the key of
    /// its notice: asking the same thing again does not notify again.
    pub async fn waiting_notices(
        &self,
        person: &PersonId,
    ) -> Result<Vec<(RequestId, RequestId)>, EngineError> {
        self.end_what_expired().await?;
        let waiting = self.waiting_of(person).await?;
        let mut notices = Vec::with_capacity(waiting.len());
        for request in waiting {
            let key = self
                .repo
                .first_request_with_identity(person, &request.identity)
                .await
                .map_err(EngineError::from)?
                .unwrap_or_else(|| request.id.clone());
            notices.push((key, request.id));
        }
        Ok(notices)
    }

    pub async fn my_requests(&self, me: &PersonAtPage) -> Result<Vec<ActionRequest>, EngineError> {
        self.end_what_expired().await?;
        self.repo
            .requests(me.id(), &[], 200)
            .await
            .map_err(EngineError::from)
    }

    /// Opens the page of a request. One that waits is compared with the store
    /// again, and what the page shows is what the person says yes to.
    pub async fn open_request(
        &self,
        me: &PersonAtPage,
        id: &RequestId,
    ) -> Result<RequestPage, EngineError> {
        self.end_what_expired().await?;
        let request = self.request_of(me.id(), id).await?;
        let (request, now) = self.compare_again(me, request).await?;
        let rules = self.rules(me.id()).await?;
        let limit = match &request.body {
            Some(body) if request.state.waits() => {
                self.limit_against(&rules, &request, &body.content).await?
            }
            _ => None,
        };
        let changes = request.body.as_ref().map_or_else(Vec::new, |body| {
            body.before
                .as_ref()
                .map_or_else(Vec::new, |before| before.changes(&body.content))
        });
        Ok(RequestPage {
            request,
            now,
            changes,
            limit,
            stopped: rules.stopped_at.is_some(),
        })
    }

    async fn limit_against(
        &self,
        rules: &RequestRules,
        request: &ActionRequest,
        content: &RequestContent,
    ) -> Result<Option<Limit>, EngineError> {
        let Some(limits) = rules.limits_at(self.now()) else {
            return Ok(Some(Limit::NotSet));
        };
        let spent = self
            .spent(&request.person_id, limits, Some(&request.id))
            .await?;
        Ok(limits.refuses(request.kind, content, spent))
    }

    /// Reads the offer again. When it is not what was asked for, the request
    /// becomes `changed` with what is new, and an earlier yes is worth nothing.
    async fn compare_again(
        &self,
        me: &PersonAtPage,
        request: ActionRequest,
    ) -> Result<(ActionRequest, Option<RequestContent>), EngineError> {
        let (Some(listing), Some(body), true) = (
            &request.listing_id,
            &request.body,
            request.state.waits() && request.kind == RequestKind::Purchase,
        ) else {
            return Ok((request, None));
        };
        let asked = &body.content;
        // A listing forgotten meanwhile, or without a price now, is one that
        // could not be asked: the page says from when the price is.
        let now = match self.read_again(&me.principal, listing).await {
            Ok((detail, true)) => self.content_of(&detail, asked.quantity, Some(asked)).ok(),
            Ok((_, false)) | Err(_) => None,
        };
        let Some(now) = now else {
            return Ok((request, None));
        };
        let same = asked.changes(&now).is_empty();
        // A list seldom says who sells; the page of the offer does. The person
        // says yes to it as well, and their limits may refuse it.
        let told = asked.seller.is_none() && now.seller.is_some();
        if same && !told {
            return Ok((request, Some(now)));
        }
        let (state, content, before) = if same {
            let content = RequestContent {
                seller: now.seller.clone(),
                ..asked.clone()
            };
            (request.state, content, body.before.clone())
        } else {
            (RequestState::Changed, now.clone(), Some(asked.clone()))
        };
        let changed = ActionRequest {
            state,
            total: content.total().map_err(EngineError::from)?,
            digest: content.digest().map_err(EngineError::from)?,
            body: Some(RequestBody {
                content,
                before,
                ..body.clone()
            }),
            ..request.clone()
        };
        let moved = self
            .repo
            .move_request(&changed, &RequestState::WAITS, &request.digest)
            .await
            .map_err(EngineError::from)?;
        if !moved {
            // Somebody else moved it in the meantime: that one stands.
            let request = self.request_of(me.id(), &request.id).await?;
            return Ok((request, Some(now)));
        }
        if !same {
            self.note(&changed, None, "request.change", "changed").await;
        }
        Ok((changed, Some(now)))
    }

    /// The yes of the person, to exactly what they saw.
    pub async fn confirm_request(
        &self,
        me: &PersonAtPage,
        id: &RequestId,
        yes: &Yes,
    ) -> Result<Decision, EngineError> {
        self.end_what_expired().await?;
        let request = self.request_of(me.id(), id).await?;
        if !request.state.waits() {
            return Ok(Decision::NotWaiting);
        }
        let now = self.now();
        if yes.shown_at.is_none_or(|at| now - at < FIRST_SECOND) {
            return Ok(Decision::TooSoon);
        }
        if yes.digest != request.digest {
            return Ok(Decision::Changed);
        }
        let (request, _) = self.compare_again(me, request).await?;
        if yes.digest != request.digest {
            return Ok(Decision::Changed);
        }
        let Some(content) = request.body.as_ref().map(|body| &body.content) else {
            return Ok(Decision::NotWaiting);
        };
        if content.is_gone() {
            return Ok(Decision::Gone);
        }
        let _deciding = self.desk.deciding.lock().await;
        let mut rules = self.rules(me.id()).await?;
        if rules.stopped_at.is_some() {
            return Ok(Decision::Stopped);
        }
        if let Some(limit) = self.limit_against(&rules, &request, content).await? {
            return Ok(Decision::Limit(limit));
        }
        let by_itself = request.kind.acts_by_itself();
        if by_itself {
            if yes.price.as_ref() != Some(&content.unit_price) {
                return Ok(Decision::WrongPrice);
            }
            if let Some(problem) = self.prove(me.id(), &mut rules, &yes.code).await? {
                return Ok(Decision::Code(problem));
            }
        }
        let now = self.now();
        let decided = ActionRequest {
            decided_at: Some(now),
            runs_at: by_itself.then(|| now + Duration::seconds(TAKE_BACK_SECONDS)),
            ..request.moved(if by_itself {
                RequestState::Confirmed
            } else {
                RequestState::Opened
            })
        };
        let moved = self
            .repo
            .move_request(&decided, &RequestState::WAITS, &request.digest)
            .await
            .map_err(EngineError::from)?;
        if !moved {
            return Ok(Decision::NotWaiting);
        }
        self.note(&decided, None, "request.confirm", decided.state.as_str())
            .await;
        Ok(if by_itself {
            Decision::Started
        } else {
            Decision::Opened
        })
    }

    /// Moves a request of the person to its end. False when it was not in one
    /// of these states any more.
    async fn end_mine(
        &self,
        me: &PersonAtPage,
        id: &RequestId,
        from: &[RequestState],
        to: RequestState,
        operation: &str,
    ) -> Result<bool, EngineError> {
        self.end_what_expired().await?;
        let request = self.request_of(me.id(), id).await?;
        let now = self.now();
        let mut end = request.ended(to, now);
        if to == RequestState::Refused {
            end.decided_at = Some(now);
        }
        let moved = self
            .repo
            .move_request(&end, from, &request.digest)
            .await
            .map_err(EngineError::from)?;
        if moved {
            self.note(&end, None, operation, to.as_str()).await;
        }
        Ok(moved)
    }

    pub async fn refuse_request(
        &self,
        me: &PersonAtPage,
        id: &RequestId,
    ) -> Result<bool, EngineError> {
        self.end_mine(
            me,
            id,
            &RequestState::WAITS,
            RequestState::Refused,
            "request.refuse",
        )
        .await
    }

    /// Takes back a yes in the minute before it is acted on.
    pub async fn take_back(&self, me: &PersonAtPage, id: &RequestId) -> Result<bool, EngineError> {
        self.end_mine(
            me,
            id,
            &[RequestState::Confirmed],
            RequestState::Cancelled,
            "request.cancel",
        )
        .await
    }

    /// "Paguei" or "Não comprei".
    pub async fn say_if_paid(
        &self,
        me: &PersonAtPage,
        id: &RequestId,
        paid: bool,
    ) -> Result<bool, EngineError> {
        let request = self.request_of(me.id(), id).await?;
        let (to, operation) = match (paid, request.kind) {
            (true, RequestKind::Purchase) => (RequestState::Done, "request.paid"),
            (false, RequestKind::Purchase) => (RequestState::Undone, "request.not_bought"),
            (true, RequestKind::Ask) => (RequestState::Done, "request.sent"),
            (false, RequestKind::Ask) => (RequestState::Undone, "request.not_sent"),
            (true, RequestKind::Publish) => (RequestState::Done, "request.done"),
            (false, RequestKind::Publish) => (RequestState::Undone, "request.not_done"),
        };
        self.end_mine(me, id, &[RequestState::Opened], to, operation)
            .await
    }

    /// Asks once more for what the person already bought. Only they can.
    pub async fn ask_again(&self, me: &PersonAtPage, id: &RequestId) -> Result<Asked, EngineError> {
        let request = self.request_of(me.id(), id).await?;
        let (RequestState::Done, RequestKind::Purchase, Some(listing_id), Some(body)) = (
            request.state,
            request.kind,
            request.listing_id.clone(),
            request.body.as_ref(),
        ) else {
            return Err(EngineError::coded(
                ErrorCode::Conflict,
                "only a purchase the person said they paid is asked for again",
            ));
        };
        let ask = PurchaseAsk {
            listing_id,
            quantity: body.content.quantity,
            variant: None,
            reason: None,
        };
        self.ask_purchase(&me.principal, None, ask, Some(&request.id))
            .await
    }

    /// "Parar tudo": cancels what waits and what has not begun, and refuses
    /// what comes. It asks for nothing.
    pub async fn stop_requests(&self, me: &PersonAtPage) -> Result<usize, EngineError> {
        let _deciding = self.desk.deciding.lock().await;
        let mut rules = self.rules(me.id()).await?;
        if rules.stopped_at.is_none() {
            rules.stopped_at = Some(self.now());
            self.keep_rules(me.id(), &rules).await?;
            self.fact(me.id(), "request.stop", "stopped").await;
        }
        let open = [
            RequestState::Waiting,
            RequestState::Changed,
            RequestState::Confirmed,
        ];
        let mut stopped = 0;
        let requests = self
            .repo
            .requests(me.id(), &open, 500)
            .await
            .map_err(EngineError::from)?;
        for request in requests {
            let end = request.ended(RequestState::Cancelled, self.now());
            let moved = self
                .repo
                .move_request(&end, &open, &request.digest)
                .await
                .map_err(EngineError::from)?;
            if moved {
                self.note(&end, None, "request.cancel", "cancelled").await;
                stopped += 1;
            }
        }
        Ok(stopped)
    }

    /// Lets requests come again. `None` when they do.
    pub async fn resume_requests(
        &self,
        me: &PersonAtPage,
        code: &str,
    ) -> Result<Option<CodeProblem>, EngineError> {
        let _deciding = self.desk.deciding.lock().await;
        let mut rules = self.rules(me.id()).await?;
        if rules.stopped_at.is_none() {
            return Ok(None);
        }
        if let Some(problem) = self.prove(me.id(), &mut rules, code).await? {
            return Ok(Some(problem));
        }
        rules.stopped_at = None;
        self.keep_rules(me.id(), &rules).await?;
        self.fact(me.id(), "request.resume", "ok").await;
        Ok(None)
    }

    // ---- the limits and the code ----------------------------------------------

    pub async fn my_rules(&self, me: &PersonAtPage) -> Result<RequestRules, EngineError> {
        self.rules(me.id()).await
    }

    /// What was confirmed in this month of the person.
    pub async fn spent_this_month(&self, me: &PersonAtPage) -> Result<i64, EngineError> {
        let rules = self.rules(me.id()).await?;
        match rules.limits_at(self.now()) {
            Some(limits) => self.spent(me.id(), limits, None).await,
            None => Ok(0),
        }
    }

    /// Narrower limits hold at once. Wider ones ask for the code and hold
    /// after an hour, so that an open session is not enough to use them.
    pub async fn set_limits(
        &self,
        me: &PersonAtPage,
        wanted: Limits,
        code: &str,
    ) -> Result<LimitsSet, EngineError> {
        wanted.check().map_err(EngineError::from)?;
        let _deciding = self.desk.deciding.lock().await;
        let now = self.now();
        let mut rules = self.rules(me.id()).await?;
        let held = rules.limits_at(now).cloned();
        let narrowed = held.as_ref().map(|held| held.narrowed_to(&wanted));
        if narrowed.as_ref() == Some(&wanted) {
            rules.limits = Some(wanted);
            rules.next = None;
            self.keep_rules(me.id(), &rules).await?;
            self.fact(me.id(), "limits.change", "ok").await;
            return Ok(LimitsSet::Now);
        }
        if let Some(problem) = self.prove(me.id(), &mut rules, code).await? {
            return Ok(LimitsSet::Code(problem));
        }
        let from = now + WIDER_AFTER;
        rules.limits = narrowed;
        rules.next = Some((wanted, from));
        self.keep_rules(me.id(), &rules).await?;
        self.fact(me.id(), "limits.widen", "in_one_hour").await;
        Ok(LimitsSet::From(from))
    }

    /// Whether an agent reads the amounts, or only that something fits.
    pub async fn hide_limits(&self, me: &PersonAtPage, hide: bool) -> Result<(), EngineError> {
        let _deciding = self.desk.deciding.lock().await;
        let mut rules = self.rules(me.id()).await?;
        if rules.hide_values != hide {
            rules.hide_values = hide;
            self.keep_rules(me.id(), &rules).await?;
            let result = if hide { "hidden" } else { "shown" };
            self.fact(me.id(), "limits.values", result).await;
        }
        Ok(())
    }

    /// Chooses the code, or another one with the one there is.
    pub async fn set_code(
        &self,
        me: &PersonAtPage,
        old: &str,
        new: &str,
    ) -> Result<Option<CodeProblem>, EngineError> {
        if !CODE_CHARS.contains(&new.chars().count()) || new.chars().any(char::is_control) {
            return Ok(Some(CodeProblem::Unfit));
        }
        let _deciding = self.desk.deciding.lock().await;
        let mut rules = self.rules(me.id()).await?;
        if rules.code.is_some() {
            if let Some(problem) = self.prove(me.id(), &mut rules, old).await? {
                return Ok(Some(problem));
            }
        }
        let new = new.to_owned();
        rules.code = Some(ConfirmationCode {
            hash: aside(move || seal(&new)).await??,
            misses: 0,
            closed_until: None,
        });
        self.keep_rules(me.id(), &rules).await?;
        self.fact(me.id(), "limits.code", "chosen").await;
        Ok(None)
    }

    /// For the command on the server: somebody forgot their code. False when
    /// there was none.
    pub async fn remove_code(&self, person: &PersonId) -> Result<bool, EngineError> {
        let mut rules = self.rules(person).await?;
        if rules.code.take().is_none() {
            return Ok(false);
        }
        self.keep_rules(person, &rules).await?;
        self.fact(person, "limits.code", "removed_on_the_server")
            .await;
        Ok(true)
    }

    /// Checks the code and counts the wrong ones. `None` when it is right.
    /// Called with `deciding` held, so that guesses are counted one by one.
    async fn prove(
        &self,
        person: &PersonId,
        rules: &mut RequestRules,
        code: &str,
    ) -> Result<Option<CodeProblem>, EngineError> {
        let now = self.now();
        let Some(known) = rules.code.as_mut() else {
            return Ok(Some(CodeProblem::NotSet));
        };
        if let Some(until) = known.closed_until {
            if until > now {
                return Ok(Some(CodeProblem::ClosedUntil(until)));
            }
            known.closed_until = None;
            known.misses = 0;
        }
        let (hash, said) = (known.hash.clone(), code.to_owned());
        // An empty field is a mistake of who types, not a guess.
        let empty = said.is_empty();
        let right = !empty && aside(move || opens(&hash, &said)).await?;
        let problem = if right {
            known.misses = 0;
            None
        } else if empty {
            Some(CodeProblem::Wrong)
        } else {
            known.misses += 1;
            if known.misses >= CODE_MISSES {
                known.closed_until = Some(now + CODE_CLOSED);
                Some(CodeProblem::ClosedUntil(now + CODE_CLOSED))
            } else {
                Some(CodeProblem::Wrong)
            }
        };
        self.keep_rules(person, rules).await?;
        if matches!(problem, Some(CodeProblem::ClosedUntil(_))) {
            self.fact(person, "limits.code", "closed_for_an_hour").await;
        }
        Ok(problem)
    }

    async fn keep_rules(&self, person: &PersonId, rules: &RequestRules) -> Result<(), EngineError> {
        self.repo
            .put_request_rules(person, rules)
            .await
            .map_err(EngineError::from)
    }

    async fn fact(&self, person: &PersonId, operation: &str, result: &str) {
        self.record(Fact {
            person,
            agent: None,
            operation,
            target: None,
            source: None,
            result,
        })
        .await;
    }

    /// Everything kept of the person, with what was asked of them and their
    /// limits, and without what is of a seller.
    pub async fn export_mine(&self, me: &PersonAtPage) -> Result<serde_json::Value, EngineError> {
        self.repo
            .export_person(me.id())
            .await
            .map_err(EngineError::from)
    }

    // ---- the agents --------------------------------------------------------------

    /// The tokens of agents of the person, the newest first.
    pub async fn my_agents(&self, me: &PersonAtPage) -> Result<Vec<TokenRecord>, EngineError> {
        let mut tokens = self.list_tokens(me.id()).await?;
        tokens.retain(|token| token.kind == TokenKind::Agent);
        Ok(tokens)
    }

    /// Makes the token of an agent. The text of it is returned only here.
    pub async fn make_agent(
        &self,
        me: &PersonAtPage,
        label: &str,
        scopes: Vec<Scope>,
        code: &str,
    ) -> Result<Result<(TokenRecord, String), CodeProblem>, EngineError> {
        let _deciding = self.desk.deciding.lock().await;
        let mut rules = self.rules(me.id()).await?;
        if let Some(problem) = self.prove(me.id(), &mut rules, code).await? {
            return Ok(Err(problem));
        }
        self.create_agent_token(me.id().clone(), label.to_owned(), scopes)
            .await
            .map(Ok)
    }

    pub async fn revoke_agent(&self, me: &PersonAtPage, id: &TokenId) -> Result<bool, EngineError> {
        // A personal token is not of an agent and is not revoked from here.
        if !self
            .my_agents(me)
            .await?
            .iter()
            .any(|token| token.id == *id)
        {
            return Ok(false);
        }
        self.revoke_token(me.id(), id).await
    }
}
