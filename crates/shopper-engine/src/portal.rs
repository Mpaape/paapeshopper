//! Short-lived, in-memory tickets that let a person move from the paapeOS app
//! (where identity comes from `X-Paapeos-Person`) to the mobile web portal
//! without putting any marketplace credential in a URL or in paapeOS.

use std::collections::HashMap;

use base64::Engine as _;
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::{ErrorCode, PersonId};
use time::{Duration, OffsetDateTime};

use crate::error::EngineError;
use crate::Engine;

const TICKET_TTL_SECONDS: i64 = 600;
const SESSION_TTL_SECONDS: i64 = 1800;
const MAX_OPEN_ENTRIES: usize = 1024;

#[derive(Default)]
pub(crate) struct PortalState {
    tickets: HashMap<String, PortalEntry>,
    sessions: HashMap<String, PortalEntry>,
}

pub(crate) struct PortalEntry {
    person_id: PersonId,
    expires_at: OffsetDateTime,
}

fn random_token() -> Result<String, EngineError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| EngineError::coded(ErrorCode::InternalError, "token generation failed"))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

impl Engine {
    /// Creates a one-time ticket for the paapeOS-identified person. The
    /// ticket is only a bootstrap for the mobile account portal; it cannot be
    /// used for any other person and it expires quickly.
    pub async fn issue_portal_ticket(&self, principal: &Principal) -> Result<String, EngineError> {
        let now = self.now();
        let ticket = random_token()?;
        let mut state = self.portal.lock().await;
        state.tickets.retain(|_, entry| entry.expires_at > now);
        state.sessions.retain(|_, entry| entry.expires_at > now);
        if state.tickets.len() >= MAX_OPEN_ENTRIES {
            return Err(EngineError::coded(
                ErrorCode::TooManyRequests,
                "too many open account portal tickets",
            ));
        }
        state.tickets.insert(
            ticket.clone(),
            PortalEntry {
                person_id: principal.person_id.clone(),
                expires_at: now + Duration::seconds(TICKET_TTL_SECONDS),
            },
        );
        Ok(ticket)
    }

    /// Consumes a ticket once and returns a short-lived portal session for
    /// the same person with only the account-management scope.
    pub async fn redeem_portal_ticket(&self, ticket: &str) -> Option<(Principal, String)> {
        let ticket = ticket.trim();
        if ticket.is_empty() || ticket.len() > 256 {
            return None;
        }
        let now = self.now();
        let mut state = self.portal.lock().await;
        let entry = state.tickets.remove(ticket)?;
        if entry.expires_at <= now {
            return None;
        }
        let session = random_token().ok()?;
        state.sessions.insert(
            session.clone(),
            PortalEntry {
                person_id: entry.person_id.clone(),
                expires_at: now + Duration::seconds(SESSION_TTL_SECONDS),
            },
        );
        Some((
            Principal {
                person_id: entry.person_id,
                scopes: vec![Scope::AccountsManage],
                token_id: None,
            },
            session,
        ))
    }

    pub async fn portal_principal(&self, session: &str) -> Option<Principal> {
        let now = self.now();
        let mut state = self.portal.lock().await;
        state.sessions.retain(|_, entry| entry.expires_at > now);
        let entry = state.sessions.get(session)?;
        Some(Principal {
            person_id: entry.person_id.clone(),
            scopes: vec![Scope::AccountsManage],
            token_id: None,
        })
    }

    /// Clears portal sessions/tickets belonging to a person (used on logout).
    pub async fn clear_portal_for(&self, person: &PersonId) {
        let mut state = self.portal.lock().await;
        state.tickets.retain(|_, entry| &entry.person_id != person);
        state.sessions.retain(|_, entry| &entry.person_id != person);
    }
}
