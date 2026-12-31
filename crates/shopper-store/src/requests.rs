//! The requests made to a person, what they decided and the history they read.

use async_trait::async_trait;
use shopper_domain::ports::{ActivityQuery, AuditEntry, RequestRepository};
use shopper_domain::requests::{
    ActionRequest, ConfirmationCode, Hold, RequestBody, RequestKind, RequestRules, RequestState,
};
use shopper_domain::{
    Currency, DomainError, ListingId, Money, PersonId, RequestId, SourceId, TokenId,
};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;
use time::OffsetDateTime;

use crate::store::{
    audit_from_row, db, enum_from_str, from_json, from_rfc, from_rfc_opt, to_json, to_rfc,
    to_rfc_opt,
};
use crate::SqliteStore;

const SELECT: &str = "SELECT r.*, c.content_json, c.before_json, c.reason, c.read_json
     FROM action_requests r LEFT JOIN request_contents c ON c.request_id = r.id";

type Tx<'a> = sqlx::Transaction<'a, sqlx::Sqlite>;

fn text(row: &SqliteRow, name: &str) -> Result<String, DomainError> {
    row.try_get::<String, _>(name).map_err(db)
}

fn text_opt(row: &SqliteRow, name: &str) -> Result<Option<String>, DomainError> {
    row.try_get::<Option<String>, _>(name).map_err(db)
}

fn request_from_row(row: &SqliteRow) -> Result<ActionRequest, DomainError> {
    let body = match text_opt(row, "content_json")? {
        None => None,
        Some(content) => Some(RequestBody {
            content: from_json(&content)?,
            before: text_opt(row, "before_json")?
                .map(|before| from_json(&before))
                .transpose()?,
            reason: text_opt(row, "reason")?,
            read_before: from_json(&text(row, "read_json")?)?,
        }),
    };
    Ok(ActionRequest {
        id: RequestId::parse(text(row, "id")?)?,
        person_id: PersonId::parse(text(row, "person_id")?)?,
        kind: enum_from_str(&text(row, "kind")?)?,
        state: enum_from_str(&text(row, "state")?)?,
        identity: text(row, "identity")?,
        source_id: SourceId::parse(text(row, "source_id")?)?,
        listing_id: text_opt(row, "listing_id")?
            .map(ListingId::parse)
            .transpose()?,
        total: Money::new(
            Currency::parse(&text(row, "currency")?)?,
            row.try_get("total_minor").map_err(db)?,
        )?,
        digest: text(row, "digest")?,
        agent_id: text_opt(row, "agent_id")?.map(TokenId::parse).transpose()?,
        agent_name: text_opt(row, "agent_name")?,
        created_at: from_rfc(&text(row, "created_at")?)?,
        expires_at: from_rfc(&text(row, "expires_at")?)?,
        decided_at: from_rfc_opt(text_opt(row, "decided_at")?)?,
        runs_at: from_rfc_opt(text_opt(row, "runs_at")?)?,
        finished_at: from_rfc_opt(text_opt(row, "finished_at")?)?,
        body,
    })
}

/// The two columns that say whether an equal request may be made.
fn held(request: &ActionRequest) -> (i64, Option<String>) {
    match request.hold() {
        Hold::Free => (0, None),
        Hold::Until(end) => (1, Some(to_rfc(end))),
        Hold::Open => (1, None),
    }
}

async fn write_body(tx: &mut Tx<'_>, request: &ActionRequest) -> Result<(), DomainError> {
    let Some(body) = &request.body else {
        return Ok(());
    };
    sqlx::query(
        "INSERT OR REPLACE INTO request_contents
         (request_id, content_json, before_json, reason, read_json) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(request.id.as_str())
    .bind(to_json(&body.content)?)
    .bind(body.before.as_ref().map(to_json).transpose()?)
    .bind(&body.reason)
    .bind(to_json(&body.read_before)?)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    Ok(())
}

/// Gives what a provisional profile decided to the person it became.
pub(crate) async fn move_requests(
    tx: &mut Tx<'_>,
    person: &PersonId,
    provisional: &PersonId,
) -> Result<(), DomainError> {
    for sql in [
        "UPDATE OR IGNORE action_requests SET person_id = ? WHERE person_id = ?",
        "UPDATE OR IGNORE request_rules SET person_id = ? WHERE person_id = ?",
        "UPDATE sale_drafts SET person_id = ? WHERE person_id = ?",
        "UPDATE audit_log SET person_id = ? WHERE person_id = ?",
        // The agents made on the page go on acting for the same person.
        "UPDATE tokens SET person_id = ? WHERE person_id = ? AND kind = 'agent'",
    ] {
        sqlx::query(sql)
            .bind(person.as_str())
            .bind(provisional.as_str())
            .execute(&mut **tx)
            .await
            .map_err(db)?;
    }
    Ok(())
}

impl SqliteStore {
    async fn requests_where(
        &self,
        condition: &str,
        binds: &[String],
    ) -> Result<Vec<ActionRequest>, DomainError> {
        let sql = format!("{SELECT} WHERE {condition}");
        let mut query = sqlx::query(&sql);
        for bind in binds {
            query = query.bind(bind);
        }
        let rows = query.fetch_all(self.pool()).await.map_err(db)?;
        rows.iter().map(request_from_row).collect()
    }
}

/// `'waiting', 'changed'`: names of the program itself, never of a caller.
fn listed(states: &[RequestState]) -> String {
    states
        .iter()
        .map(|state| format!("'{}'", state.as_str()))
        .collect::<Vec<_>>()
        .join(", ")
}

#[async_trait]
impl RequestRepository for SqliteStore {
    async fn insert_request(
        &self,
        request: &ActionRequest,
        again_after: Option<&RequestId>,
        now: OffsetDateTime,
    ) -> Result<Option<RequestId>, DomainError> {
        let mut tx = self.begin().await?;
        sqlx::query(
            "UPDATE action_requests SET held = 0
             WHERE person_id = ?1 AND held = 1 AND (held_until <= ?2 OR (id = ?3 AND state = 'done'))",
        )
        .bind(request.person_id.as_str())
        .bind(to_rfc(now))
        .bind(again_after.map(RequestId::as_str))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let equal = sqlx::query(
            "SELECT id FROM action_requests WHERE person_id = ? AND identity = ? AND held = 1",
        )
        .bind(request.person_id.as_str())
        .bind(&request.identity)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        if let Some(row) = equal {
            let id = RequestId::parse(text(&row, "id")?)?;
            tx.rollback().await.map_err(db)?;
            return Ok(Some(id));
        }
        let (held, held_until) = held(request);
        sqlx::query(
            "INSERT INTO action_requests (id, person_id, kind, state, identity, held, held_until,
                source_id, listing_id, currency, total_minor, digest, agent_id, agent_name,
                created_at, expires_at, decided_at, runs_at, finished_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(request.id.as_str())
        .bind(request.person_id.as_str())
        .bind(request.kind.as_str())
        .bind(request.state.as_str())
        .bind(&request.identity)
        .bind(held)
        .bind(held_until)
        .bind(request.source_id.as_str())
        .bind(request.listing_id.as_ref().map(ListingId::as_str))
        .bind(request.total.currency().code())
        .bind(request.total.minor_units())
        .bind(&request.digest)
        .bind(request.agent_id.as_ref().map(TokenId::as_str))
        .bind(&request.agent_name)
        .bind(to_rfc(request.created_at))
        .bind(to_rfc(request.expires_at))
        .bind(to_rfc_opt(request.decided_at))
        .bind(to_rfc_opt(request.runs_at))
        .bind(to_rfc_opt(request.finished_at))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        write_body(&mut tx, request).await?;
        tx.commit().await.map_err(db)?;
        Ok(None)
    }

    async fn held_request(
        &self,
        person: &PersonId,
        identity: &str,
        again_after: Option<&RequestId>,
        now: OffsetDateTime,
    ) -> Result<Option<RequestId>, DomainError> {
        let row = sqlx::query(
            "SELECT id FROM action_requests WHERE person_id = ?1 AND identity = ?2 AND held = 1
             AND (held_until IS NULL OR held_until > ?3)
             AND (?4 IS NULL OR id <> ?4 OR state <> 'done')",
        )
        .bind(person.as_str())
        .bind(identity)
        .bind(to_rfc(now))
        .bind(again_after.map(RequestId::as_str))
        .fetch_optional(self.pool())
        .await
        .map_err(db)?;
        row.map(|row| RequestId::parse(text(&row, "id")?))
            .transpose()
    }

    async fn request(
        &self,
        person: &PersonId,
        id: &RequestId,
    ) -> Result<Option<ActionRequest>, DomainError> {
        let binds = [id.to_string(), person.to_string()];
        Ok(self
            .requests_where("r.id = ? AND r.person_id = ?", &binds)
            .await?
            .pop())
    }

    async fn requests(
        &self,
        person: &PersonId,
        states: &[RequestState],
        limit: u16,
    ) -> Result<Vec<ActionRequest>, DomainError> {
        let only = if states.is_empty() {
            String::new()
        } else {
            format!("AND r.state IN ({})", listed(states))
        };
        let condition = format!(
            "r.person_id = ? {only} ORDER BY r.created_at DESC, r.id DESC LIMIT {}",
            limit.clamp(1, 500)
        );
        self.requests_where(&condition, &[person.to_string()]).await
    }

    async fn move_request(
        &self,
        request: &ActionRequest,
        from: &[RequestState],
        digest: &str,
    ) -> Result<bool, DomainError> {
        let mut tx = self.begin().await?;
        let (held, held_until) = held(request);
        let sql = format!(
            "UPDATE action_requests SET state = ?, held = ?, held_until = ?, currency = ?,
                total_minor = ?, digest = ?, decided_at = ?, runs_at = ?, finished_at = ?
             WHERE id = ? AND person_id = ? AND digest = ? AND state IN ({})",
            listed(from)
        );
        let moved = sqlx::query(&sql)
            .bind(request.state.as_str())
            .bind(held)
            .bind(held_until)
            .bind(request.total.currency().code())
            .bind(request.total.minor_units())
            .bind(&request.digest)
            .bind(to_rfc_opt(request.decided_at))
            .bind(to_rfc_opt(request.runs_at))
            .bind(to_rfc_opt(request.finished_at))
            .bind(request.id.as_str())
            .bind(request.person_id.as_str())
            .bind(digest)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        if moved.rows_affected() == 0 {
            tx.rollback().await.map_err(db)?;
            return Ok(false);
        }
        write_body(&mut tx, request).await?;
        tx.commit().await.map_err(db)?;
        Ok(true)
    }

    async fn last_answers(
        &self,
        person: &PersonId,
        kind: RequestKind,
        limit: u16,
    ) -> Result<Vec<(RequestState, OffsetDateTime)>, DomainError> {
        sqlx::query(
            "SELECT state, decided_at FROM action_requests
             WHERE person_id = ? AND kind = ? AND decided_at IS NOT NULL AND agent_id IS NOT NULL
             ORDER BY decided_at DESC, rowid DESC LIMIT ?",
        )
        .bind(person.as_str())
        .bind(kind.as_str())
        .bind(i64::from(limit))
        .fetch_all(self.pool())
        .await
        .map_err(db)?
        .iter()
        .map(|row| {
            Ok((
                enum_from_str(&text(row, "state")?)?,
                from_rfc(&text(row, "decided_at")?)?,
            ))
        })
        .collect()
    }

    async fn confirmed_total(
        &self,
        person: &PersonId,
        since: OffsetDateTime,
        without: Option<&RequestId>,
    ) -> Result<i64, DomainError> {
        sqlx::query(
            "SELECT COALESCE(SUM(total_minor), 0) AS total FROM action_requests
             WHERE person_id = ?1 AND kind = 'purchase' AND state IN ('opened', 'done')
             AND decided_at >= ?2 AND (?3 IS NULL OR id <> ?3)",
        )
        .bind(person.as_str())
        .bind(to_rfc(since))
        .bind(without.map(RequestId::as_str))
        .fetch_one(self.pool())
        .await
        .map_err(db)?
        .try_get("total")
        .map_err(db)
    }

    async fn agent_requests_since(
        &self,
        person: &PersonId,
        agent: &TokenId,
        since: OffsetDateTime,
    ) -> Result<usize, DomainError> {
        let row = sqlx::query(
            "SELECT COUNT(*) AS made FROM action_requests
             WHERE person_id = ?1 AND agent_id = ?2 AND created_at >= ?3",
        )
        .bind(person.as_str())
        .bind(agent.as_str())
        .bind(to_rfc(since))
        .fetch_one(self.pool())
        .await
        .map_err(db)?;
        let made: i64 = row.try_get("made").map_err(db)?;
        Ok(usize::try_from(made).unwrap_or(0))
    }

    async fn equal_requests(
        &self,
        person: &PersonId,
        identity: &str,
    ) -> Result<usize, DomainError> {
        let row = sqlx::query(
            "SELECT COUNT(*) AS made FROM action_requests
             WHERE person_id = ?1 AND identity = ?2",
        )
        .bind(person.as_str())
        .bind(identity)
        .fetch_one(self.pool())
        .await
        .map_err(db)?;
        let made: i64 = row.try_get("made").map_err(db)?;
        Ok(usize::try_from(made).unwrap_or(0))
    }

    async fn first_request_with_identity(
        &self,
        person: &PersonId,
        identity: &str,
    ) -> Result<Option<RequestId>, DomainError> {
        let row = sqlx::query(
            "SELECT id FROM action_requests
             WHERE person_id = ?1 AND identity = ?2
             ORDER BY created_at ASC, rowid ASC LIMIT 1",
        )
        .bind(person.as_str())
        .bind(identity)
        .fetch_optional(self.pool())
        .await
        .map_err(db)?;
        row.map(|row| RequestId::parse(text(&row, "id")?))
            .transpose()
    }

    async fn hold_request(
        &self,
        person: &PersonId,
        id: &RequestId,
        until: OffsetDateTime,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "UPDATE action_requests SET held = 1, held_until = ?
             WHERE id = ? AND person_id = ? AND state = 'cancelled'",
        )
        .bind(to_rfc(until))
        .bind(id.as_str())
        .bind(person.as_str())
        .execute(self.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn expire_requests(
        &self,
        now: OffsetDateTime,
    ) -> Result<Vec<ActionRequest>, DomainError> {
        let over = self
            .requests_where(
                &format!(
                    "r.state IN ({}) AND r.expires_at <= ?",
                    listed(&RequestState::WAITS)
                ),
                &[to_rfc(now)],
            )
            .await?;
        let mut expired = Vec::new();
        for request in over {
            let end = request.ended(RequestState::Expired, now);
            // Answered in the meantime, it did not expire.
            if self
                .move_request(&end, &RequestState::WAITS, &request.digest)
                .await?
            {
                expired.push(end);
            }
        }
        Ok(expired)
    }

    async fn due_requests(&self, now: OffsetDateTime) -> Result<Vec<ActionRequest>, DomainError> {
        self.requests_where(
            "r.state = 'confirmed' AND r.runs_at <= ? ORDER BY r.runs_at LIMIT 20",
            &[to_rfc(now)],
        )
        .await
    }

    async fn running_requests(&self) -> Result<Vec<ActionRequest>, DomainError> {
        self.requests_where("r.state = 'running'", &[]).await
    }

    async fn request_rules(&self, person: &PersonId) -> Result<RequestRules, DomainError> {
        let row = sqlx::query("SELECT * FROM request_rules WHERE person_id = ?")
            .bind(person.as_str())
            .fetch_optional(self.pool())
            .await
            .map_err(db)?;
        let Some(row) = row else {
            return Ok(RequestRules::default());
        };
        let next = match (
            text_opt(&row, "next_limits_json")?,
            text_opt(&row, "next_from")?,
        ) {
            (Some(limits), Some(from)) => Some((from_json(&limits)?, from_rfc(&from)?)),
            _ => None,
        };
        let code = match text_opt(&row, "code_hash")? {
            Some(hash) => Some(ConfirmationCode {
                hash,
                misses: row.try_get::<i64, _>("code_misses").map_err(db)? as u32,
                closed_until: from_rfc_opt(text_opt(&row, "code_closed_until")?)?,
            }),
            None => None,
        };
        Ok(RequestRules {
            limits: text_opt(&row, "limits_json")?
                .map(|limits| from_json(&limits))
                .transpose()?,
            next,
            hide_values: row.try_get::<i64, _>("hide_values").map_err(db)? != 0,
            stopped_at: from_rfc_opt(text_opt(&row, "stopped_at")?)?,
            code,
        })
    }

    async fn put_request_rules(
        &self,
        person: &PersonId,
        rules: &RequestRules,
    ) -> Result<(), DomainError> {
        let code = rules.code.as_ref();
        sqlx::query(
            "INSERT OR REPLACE INTO request_rules (person_id, limits_json, next_limits_json,
                next_from, hide_values, stopped_at, code_hash, code_misses, code_closed_until)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(person.as_str())
        .bind(rules.limits.as_ref().map(to_json).transpose()?)
        .bind(
            rules
                .next
                .as_ref()
                .map(|(limits, _)| to_json(limits))
                .transpose()?,
        )
        .bind(rules.next.as_ref().map(|(_, from)| to_rfc(*from)))
        .bind(i64::from(rules.hide_values))
        .bind(to_rfc_opt(rules.stopped_at))
        .bind(code.map(|code| code.hash.as_str()))
        .bind(i64::from(code.map_or(0, |code| code.misses)))
        .bind(to_rfc_opt(code.and_then(|code| code.closed_until)))
        .execute(self.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn list_activity(
        &self,
        person: &PersonId,
        query: &ActivityQuery,
    ) -> Result<Vec<AuditEntry>, DomainError> {
        sqlx::query(
            "SELECT * FROM audit_log WHERE person_id = ?1
             AND (?2 IS NULL OR substr(operation, 1, length(?2)) = ?2)
             AND (?3 IS NULL OR source_id = ?3) AND (?4 IS NULL OR agent = ?4)
             AND (?5 IS NULL OR created_at >= ?5)
             ORDER BY created_at DESC, rowid DESC LIMIT ?6",
        )
        .bind(person.as_str())
        .bind(query.kind.as_ref().map(|kind| format!("{kind}.")))
        .bind(query.source_id.as_ref().map(SourceId::as_str))
        .bind(&query.agent)
        .bind(to_rfc_opt(query.from))
        .bind(i64::from(query.limit.clamp(1, 1000)))
        .fetch_all(self.pool())
        .await
        .map_err(db)?
        .iter()
        .map(audit_from_row)
        .collect()
    }
}
