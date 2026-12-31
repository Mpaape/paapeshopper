//! How long each thing is kept (ADR 0013). A price and its day stay; who sold
//! it, what was asked for and the texts of a request do not.

use shopper_domain::auth::{Principal, Scope};
use shopper_domain::ports::Deadlines;
use time::Duration;

use crate::activity::Fact;
use crate::error::EngineError;
use crate::Engine;

pub const PRIVATE_LISTING_HOURS: i64 = 24;
pub const SELLER_DAYS: i64 = 30;
pub const DROPPED_REQUEST_DAYS: i64 = 30;
pub const SENT_TEXT_DAYS: i64 = 180;
pub const PURCHASE_DAYS: i64 = 365;
pub const PURCHASE_SELLER_DAYS: i64 = 90;
pub const IDEMPOTENCY_DAYS: i64 = 7;
pub const ACTIVITY_DAYS: i64 = 180;
pub const DRAFT_DAYS: i64 = 90;

impl Engine {
    /// Forgets what is over its time, and again whoever asked to be forgotten.
    pub async fn forget_by_date(&self) -> Result<u64, EngineError> {
        let now = self.now();
        let days = |days| now - Duration::days(days);
        let deadlines = Deadlines {
            private_listings: now - Duration::hours(PRIVATE_LISTING_HOURS),
            sellers: days(SELLER_DAYS),
            dropped_requests: days(DROPPED_REQUEST_DAYS),
            sent_texts: days(SENT_TEXT_DAYS),
            purchases: days(PURCHASE_DAYS),
            purchase_sellers: days(PURCHASE_SELLER_DAYS),
            idempotency: days(IDEMPOTENCY_DAYS),
            activity: days(ACTIVITY_DAYS),
            drafts: days(DRAFT_DAYS),
        };
        let gone = self
            .repo
            .forget_by_date(&deadlines, 500)
            .await
            .map_err(EngineError::from)?;
        let again = self.repo.erase_again().await.map_err(EngineError::from)?;
        Ok(gone + again)
    }

    /// Takes a seller out of the listings and requests of everybody. The
    /// history says that it was done and not to whom.
    pub async fn erase_seller(
        &self,
        principal: &Principal,
        name: &str,
    ) -> Result<u64, EngineError> {
        principal
            .require(Scope::AdminSources)
            .map_err(EngineError::from)?;
        let erased = self
            .repo
            .erase_seller(name)
            .await
            .map_err(EngineError::from)?;
        self.record(Fact {
            person: &principal.person_id,
            agent: None,
            operation: "seller.erase",
            target: None,
            source: None,
            result: "ok",
        })
        .await;
        Ok(erased)
    }
}
