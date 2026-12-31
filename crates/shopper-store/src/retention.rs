//! Forgetting: what is over its time, and who asked not to be kept.
//!
//! Who was erased is remembered in a file beside the database, as a digest and
//! never by name. A copy of the database made before the request still has the
//! person; the file does not go back in time with it.

use std::collections::BTreeSet;
use std::io::Write as _;

use async_trait::async_trait;
use sha2::{Digest, Sha256};
use shopper_domain::normalize::matching_key;
use shopper_domain::ports::{Deadlines, Repository, RetentionRepository};
use shopper_domain::DomainError;
use sqlx::Row;

use crate::store::{db, storage, to_rfc};
use crate::SqliteStore;

/// Nobody kept it: no favorite, collection, monitor or alert has it.
const UNKEPT: &str = "NOT EXISTS (SELECT 1 FROM favorites f WHERE f.listing_id = l.id)
    AND NOT EXISTS (SELECT 1 FROM collection_items c WHERE c.listing_id = l.id)
    AND NOT EXISTS (SELECT 1 FROM watches w WHERE w.listing_id = l.id)
    AND NOT EXISTS (SELECT 1 FROM watch_seen s WHERE s.listing_id = l.id)
    AND NOT EXISTS (SELECT 1 FROM watch_occurrences o WHERE o.listing_id = l.id)";

/// The digest is dropped with the seller, so that the next answer of the
/// store is written whole and not taken for one already known.
const WITHOUT_SELLER: &str = "seller_name = NULL, seller_public_id = NULL,
    provenance_json = '[]', content_digest = NULL";

const REQUEST_WITHOUT_SELLER: &str = "content_json = json_remove(content_json, '$.seller'),
    before_json = json_remove(before_json, '$.seller')";

impl SqliteStore {
    async fn change(&self, sql: &str, binds: &[String]) -> Result<u64, DomainError> {
        let mut query = sqlx::query(sql);
        for bind in binds {
            query = query.bind(bind);
        }
        let done = query.execute(self.pool()).await.map_err(db)?;
        Ok(done.rows_affected())
    }

    /// Every name of a seller that is kept, as it is written.
    async fn seller_names(&self) -> Result<BTreeSet<String>, DomainError> {
        let rows = sqlx::query(
            "SELECT seller_name AS name FROM listing_observations WHERE seller_name IS NOT NULL
             UNION SELECT json_extract(content_json, '$.seller.name') FROM request_contents
             UNION SELECT json_extract(before_json, '$.seller.name') FROM request_contents",
        )
        .fetch_all(self.pool())
        .await
        .map_err(db)?;
        let mut names = BTreeSet::new();
        for row in &rows {
            names.extend(row.try_get::<Option<String>, _>("name").map_err(db)?);
        }
        Ok(names)
    }

    async fn erase_names(&self, names: &[String]) -> Result<u64, DomainError> {
        let mut changed = 0;
        for name in names {
            let name = [name.clone()];
            changed += self
                .change(
                    &format!(
                        "UPDATE listing_observations SET {WITHOUT_SELLER} WHERE seller_name = ?"
                    ),
                    &name,
                )
                .await?;
            changed += self
                .change(
                    &format!(
                        "UPDATE request_contents SET {REQUEST_WITHOUT_SELLER}
                         WHERE json_extract(content_json, '$.seller.name') = ?1
                         OR json_extract(before_json, '$.seller.name') = ?1"
                    ),
                    &name,
                )
                .await?;
        }
        Ok(changed)
    }

    /// Told apart only by who has the secret of this installation.
    async fn erased_mark(&self, name: &str) -> Result<String, DomainError> {
        let secret = self.get_or_init_secret("cursor_hmac_key", 32).await?;
        let mut hash = Sha256::new();
        hash.update(b"erased|");
        hash.update(&secret);
        hash.update(matching_key(name).as_bytes());
        Ok(format!("{:x}", hash.finalize()))
    }

    fn erased_marks(&self) -> Result<BTreeSet<String>, DomainError> {
        match std::fs::read_to_string(self.erased_file()) {
            Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
            Err(error) => Err(storage(format!("could not read who was erased: {error}"))),
        }
    }
}

#[async_trait]
impl RetentionRepository for SqliteStore {
    async fn forget_by_date(&self, deadlines: &Deadlines, limit: u32) -> Result<u64, DomainError> {
        let at = |moment| [to_rfc(moment)];
        let mut gone = self
            .change(
                "DELETE FROM idempotency WHERE created_at < ?",
                &at(deadlines.idempotency),
            )
            .await?;
        gone += self
            .change(
                "DELETE FROM audit_log WHERE created_at < ?",
                &at(deadlines.activity),
            )
            .await?;
        // With a draft go its photos.
        gone += self
            .change(
                "DELETE FROM sale_drafts WHERE updated_at < ?",
                &at(deadlines.drafts),
            )
            .await?;
        gone += self
            .change(
                "DELETE FROM request_contents WHERE request_id IN (SELECT id FROM action_requests
                 WHERE state IN ('refused', 'expired', 'cancelled', 'failed', 'undone')
                 AND finished_at < ?)",
                &at(deadlines.dropped_requests),
            )
            .await?;
        gone += self
            .change(
                "DELETE FROM request_contents WHERE request_id IN (SELECT id FROM action_requests
                 WHERE kind <> 'purchase' AND state IN ('done', 'uncertain') AND finished_at < ?)",
                &at(deadlines.sent_texts),
            )
            .await?;
        gone += self
            .change(
                &format!(
                    "UPDATE request_contents SET {REQUEST_WITHOUT_SELLER}
                     WHERE json_type(content_json, '$.seller') IS NOT NULL
                     AND request_id IN (SELECT id FROM action_requests WHERE decided_at < ?)"
                ),
                &at(deadlines.purchase_sellers),
            )
            .await?;
        // With the line goes its content.
        gone += self
            .change(
                "DELETE FROM action_requests WHERE created_at < ?",
                &at(deadlines.purchases),
            )
            .await?;
        gone += self
            .change(
                &format!(
                    "DELETE FROM listings WHERE id IN (SELECT l.id FROM listings l
                     WHERE l.scope_id <> 'public' AND l.last_seen_at < ? AND {UNKEPT} LIMIT {limit})"
                ),
                &at(deadlines.private_listings),
            )
            .await?;
        gone += self
            .change(
                &format!(
                    "UPDATE listing_observations SET {WITHOUT_SELLER} WHERE id IN (
                     SELECT o.id FROM listing_observations o JOIN listings l ON l.id = o.listing_id
                     WHERE (o.seller_name IS NOT NULL OR o.seller_public_id IS NOT NULL)
                     AND l.last_seen_at < ? AND {UNKEPT} LIMIT {limit})"
                ),
                &at(deadlines.sellers),
            )
            .await?;
        Ok(gone)
    }

    async fn erase_seller(&self, name: &str) -> Result<u64, DomainError> {
        let wanted = matching_key(name);
        if wanted.is_empty() {
            return Err(DomainError::invalid("name the seller to erase"));
        }
        let mark = self.erased_mark(name).await?;
        if !self.erased_marks()?.contains(&mark) {
            // Remembered first: a request that is cut here is done later.
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.erased_file())
                .and_then(|mut file| writeln!(file, "{mark}"))
                .map_err(|error| storage(format!("could not record the request: {error}")))?;
        }
        let names: Vec<String> = self
            .seller_names()
            .await?
            .into_iter()
            .filter(|known| matching_key(known) == wanted)
            .collect();
        self.erase_names(&names).await
    }

    async fn erase_again(&self) -> Result<u64, DomainError> {
        let marks = self.erased_marks()?;
        if marks.is_empty() {
            return Ok(0);
        }
        let mut back = Vec::new();
        for name in self.seller_names().await? {
            if marks.contains(&self.erased_mark(&name).await?) {
                back.push(name);
            }
        }
        self.erase_names(&back).await
    }
}
