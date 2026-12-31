//! Scopes of API, MCP and web clients, and the token record kept in the store
//! (only the hash of a token is ever stored).

use std::fmt;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::error::DomainError;
use crate::ids::{PersonId, TokenId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    #[serde(rename = "sources:read")]
    SourcesRead,
    #[serde(rename = "listings:read")]
    ListingsRead,
    #[serde(rename = "history:read")]
    HistoryRead,
    #[serde(rename = "favorites:read")]
    FavoritesRead,
    #[serde(rename = "favorites:write")]
    FavoritesWrite,
    #[serde(rename = "watches:read")]
    WatchesRead,
    #[serde(rename = "watches:write")]
    WatchesWrite,
    #[serde(rename = "admin:sources")]
    AdminSources,
    #[serde(rename = "accounts:manage")]
    AccountsManage,
    #[serde(rename = "purchases:read")]
    PurchasesRead,
    #[serde(rename = "sales:read")]
    SalesRead,
    #[serde(rename = "questions:read")]
    QuestionsRead,
    #[serde(rename = "drafts:write")]
    DraftsWrite,
    #[serde(rename = "requests:read")]
    RequestsRead,
    #[serde(rename = "ask:request")]
    AskRequest,
    #[serde(rename = "sell:request")]
    SellRequest,
    #[serde(rename = "buy:request")]
    BuyRequest,
}

impl Scope {
    /// Everything the installation token and a personal token may hold. The
    /// scopes of [`Scope::AGENT_ONLY`] are not here on purpose.
    pub const ALL: [Scope; 9] = [
        Scope::SourcesRead,
        Scope::ListingsRead,
        Scope::HistoryRead,
        Scope::FavoritesRead,
        Scope::FavoritesWrite,
        Scope::WatchesRead,
        Scope::WatchesWrite,
        Scope::AdminSources,
        Scope::AccountsManage,
    ];

    /// Only a token made for one agent holds these, so the history can say
    /// which agent asked. None of them confirms anything.
    pub const AGENT_ONLY: [Scope; 8] = [
        Scope::PurchasesRead,
        Scope::SalesRead,
        Scope::QuestionsRead,
        Scope::DraftsWrite,
        Scope::RequestsRead,
        Scope::AskRequest,
        Scope::SellRequest,
        Scope::BuyRequest,
    ];

    /// Whether a token of this kind may hold the scope. An agent never turns
    /// stores on, pairs a device or touches an account.
    pub fn fits(self, kind: TokenKind) -> bool {
        match kind {
            TokenKind::Personal => Self::ALL.contains(&self),
            TokenKind::Agent => !matches!(self, Self::AdminSources | Self::AccountsManage),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SourcesRead => "sources:read",
            Self::ListingsRead => "listings:read",
            Self::HistoryRead => "history:read",
            Self::FavoritesRead => "favorites:read",
            Self::FavoritesWrite => "favorites:write",
            Self::WatchesRead => "watches:read",
            Self::WatchesWrite => "watches:write",
            Self::AdminSources => "admin:sources",
            Self::AccountsManage => "accounts:manage",
            Self::PurchasesRead => "purchases:read",
            Self::SalesRead => "sales:read",
            Self::QuestionsRead => "questions:read",
            Self::DraftsWrite => "drafts:write",
            Self::RequestsRead => "requests:read",
            Self::AskRequest => "ask:request",
            Self::SellRequest => "sell:request",
            Self::BuyRequest => "buy:request",
        }
    }

    pub fn parse(value: &str) -> Result<Self, DomainError> {
        Self::ALL
            .into_iter()
            .chain(Self::AGENT_ONLY)
            .find(|scope| scope.as_str() == value)
            .ok_or_else(|| DomainError::invalid(format!("unknown scope '{value}'")))
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The authenticated caller of an operation. Never derived from a header
/// without validating the bearer token first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub person_id: PersonId,
    pub scopes: Vec<Scope>,
    pub token_id: Option<TokenId>,
}

impl Principal {
    pub fn has(&self, scope: Scope) -> bool {
        self.scopes.contains(&scope)
    }

    pub fn require(&self, scope: Scope) -> Result<(), DomainError> {
        if self.has(scope) {
            Ok(())
        } else {
            Err(DomainError::Forbidden)
        }
    }
}

/// Who a token was made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    /// The person themself: it also opens the web interface.
    #[default]
    Personal,
    /// A program that acts for the person: REST and MCP only, never a page.
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenRecord {
    pub id: TokenId,
    #[serde(default)]
    pub kind: TokenKind,
    pub person_id: PersonId,
    pub label: String,
    #[serde(skip_serializing)]
    pub token_hash: String,
    pub scopes: Vec<Scope>,
    pub created_at: OffsetDateTime,
    pub last_used_at: Option<OffsetDateTime>,
    pub revoked_at: Option<OffsetDateTime>,
    /// When it stops working by itself; a personal token does not.
    #[serde(default)]
    pub expires_at: Option<OffsetDateTime>,
}

impl TokenRecord {
    pub fn is_valid_at(&self, now: OffsetDateTime) -> bool {
        self.is_active() && self.expires_at.is_none_or(|end| end > now)
    }

    pub fn is_active(&self) -> bool {
        self.revoked_at.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_round_trip_and_unknown_is_rejected() {
        for scope in Scope::ALL.into_iter().chain(Scope::AGENT_ONLY) {
            assert_eq!(Scope::parse(scope.as_str()).unwrap(), scope);
            let json = serde_json::to_string(&scope).unwrap();
            assert_eq!(json, format!("\"{}\"", scope.as_str()));
        }
        assert!(Scope::parse("admin:all").is_err());
    }

    #[test]
    fn an_agent_never_holds_what_is_the_persons_and_a_personal_token_never_asks() {
        for scope in Scope::AGENT_ONLY {
            assert!(scope.fits(TokenKind::Agent), "{scope}");
            assert!(!scope.fits(TokenKind::Personal), "{scope}");
        }
        for scope in [Scope::AdminSources, Scope::AccountsManage] {
            assert!(!scope.fits(TokenKind::Agent), "{scope}");
        }
        assert!(Scope::ListingsRead.fits(TokenKind::Agent));
        assert!(Scope::ALL
            .iter()
            .all(|scope| scope.fits(TokenKind::Personal)));
    }

    #[test]
    fn principal_requires_scope() {
        let p = Principal {
            person_id: PersonId::parse("ana").unwrap(),
            scopes: vec![Scope::FavoritesRead],
            token_id: None,
        };
        assert!(p.require(Scope::FavoritesRead).is_ok());
        assert_eq!(
            p.require(Scope::FavoritesWrite),
            Err(DomainError::Forbidden)
        );
    }
}
