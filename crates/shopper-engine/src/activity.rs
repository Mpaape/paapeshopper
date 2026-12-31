//! The history a person reads: one line for each fact, of that person only.
//! It is written once and never changed; it holds no price, text or name of a
//! seller, only what was done, by whom, where and how it ended.

use shopper_domain::auth::{Principal, Scope};
use shopper_domain::ports::{ActivityQuery, AuditEntry};
use shopper_domain::{AuditId, ErrorCode, PersonId, SourceId};

use crate::error::EngineError;
use crate::Engine;

/// The kinds of fact there are, by the first part of the operation.
pub const ACTIVITY_KINDS: [&str; 8] = [
    "request", "draft", "limits", "agent", "account", "device", "source", "seller",
];

/// Who did what a line tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doer<'a> {
    Person,
    Agent(&'a str),
    /// The program: a time that ran out, an offer that changed.
    Itself,
}

pub fn doer(entry: &AuditEntry) -> Doer<'_> {
    match (&entry.agent, entry.operation.as_str()) {
        // The agent named is the one whose token it is.
        (_, "agent.create" | "agent.revoke") => Doer::Person,
        (Some(agent), _) => Doer::Agent(agent),
        (None, "request.expire" | "request.change" | "request.run" | "request.end") => Doer::Itself,
        (None, _) => Doer::Person,
    }
}

/// One fact to be written.
pub(crate) struct Fact<'a> {
    pub person: &'a PersonId,
    /// The name of the agent, when it was not the person.
    pub agent: Option<&'a str>,
    pub operation: &'a str,
    pub target: Option<&'a str>,
    pub source: Option<&'a SourceId>,
    pub result: &'a str,
}

impl Engine {
    pub(crate) async fn record(&self, fact: Fact<'_>) {
        let id = format!(
            "{}{}",
            AuditId::PREFIX,
            ulid::Ulid::new().to_string().to_ascii_lowercase()
        );
        let Ok(id) = AuditId::parse(id) else {
            return;
        };
        let entry = AuditEntry {
            id,
            actor: fact.person.as_str().to_owned(),
            operation: fact.operation.to_owned(),
            target: fact.target.map(str::to_owned),
            result: fact.result.to_owned(),
            correlation_id: None,
            created_at: self.now(),
            person_id: Some(fact.person.clone()),
            agent: fact.agent.map(str::to_owned),
            source_id: fact.source.cloned(),
        };
        if let Err(error) = self.repo.append_audit(&entry).await {
            tracing::warn!(%error, operation = fact.operation, "a fact was not recorded");
        }
    }

    /// The person's own history, newest first.
    pub async fn list_activity(
        &self,
        principal: &Principal,
        query: &ActivityQuery,
    ) -> Result<Vec<AuditEntry>, EngineError> {
        principal
            .require(Scope::HistoryRead)
            .map_err(EngineError::from)?;
        if let Some(kind) = &query.kind {
            if !ACTIVITY_KINDS.contains(&kind.as_str()) {
                return Err(EngineError::coded(
                    ErrorCode::InvalidRequest,
                    format!("kind is one of {}", ACTIVITY_KINDS.join(", ")),
                ));
            }
        }
        self.repo
            .list_activity(&principal.person_id, query)
            .await
            .map_err(EngineError::from)
    }
}
