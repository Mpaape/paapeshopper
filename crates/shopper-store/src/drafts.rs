//! What each person wants to sell, with the photos.

use std::collections::HashMap;

use async_trait::async_trait;
use shopper_domain::drafts::{DraftPhoto, PhotoOrigin, SaleDraft};
use shopper_domain::ports::DraftRepository;
use shopper_domain::{DomainError, DraftId, PersonId, PhotoId, TokenId};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;
use time::OffsetDateTime;

use crate::store::{db, enum_from_str, from_json, from_rfc, to_json, to_rfc};
use crate::SqliteStore;

fn text(row: &SqliteRow, name: &str) -> Result<String, DomainError> {
    row.try_get(name).map_err(db)
}

fn text_opt(row: &SqliteRow, name: &str) -> Result<Option<String>, DomainError> {
    row.try_get(name).map_err(db)
}

fn draft_from_row(row: &SqliteRow, photos: Vec<DraftPhoto>) -> Result<SaleDraft, DomainError> {
    Ok(SaleDraft {
        id: DraftId::parse(text(row, "id")?)?,
        person_id: PersonId::parse(text(row, "person_id")?)?,
        body: from_json(&text(row, "body_json")?)?,
        photos,
        agent_id: text_opt(row, "agent_id")?.map(TokenId::parse).transpose()?,
        agent_name: text_opt(row, "agent_name")?,
        created_at: from_rfc(&text(row, "created_at")?)?,
        updated_at: from_rfc(&text(row, "updated_at")?)?,
    })
}

fn photo_from_row(row: &SqliteRow) -> Result<DraftPhoto, DomainError> {
    Ok(DraftPhoto {
        id: PhotoId::parse(text(row, "id")?)?,
        width: row.try_get("width").map_err(db)?,
        height: row.try_get("height").map_err(db)?,
        by_agent: row.try_get("by_agent").map_err(db)?,
        origin: text_opt(row, "origin")?
            .map(|origin| enum_from_str(&origin))
            .transpose()?,
    })
}

impl SqliteStore {
    /// The photos of the drafts of a person, without the pictures.
    async fn photos_of(
        &self,
        person: &PersonId,
    ) -> Result<HashMap<String, Vec<DraftPhoto>>, DomainError> {
        let rows = sqlx::query(
            "SELECT p.id, p.draft_id, p.width, p.height, p.by_agent, p.origin
             FROM draft_photos p JOIN sale_drafts d ON d.id = p.draft_id
             WHERE d.person_id = ? ORDER BY p.added_at, p.id",
        )
        .bind(person.as_str())
        .fetch_all(self.pool())
        .await
        .map_err(db)?;
        let mut photos: HashMap<String, Vec<DraftPhoto>> = HashMap::new();
        for row in &rows {
            photos
                .entry(text(row, "draft_id")?)
                .or_default()
                .push(photo_from_row(row)?);
        }
        Ok(photos)
    }

    /// Changes a photo, and with it the day the draft was last touched.
    async fn change_photo(
        &self,
        sql: &str,
        binds: &[&str],
        draft: &DraftId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError> {
        let mut tx = self.begin().await?;
        let mut query = sqlx::query(sql);
        for bind in binds {
            query = query.bind(*bind);
        }
        let done = query.execute(&mut *tx).await.map_err(db)?;
        sqlx::query("UPDATE sale_drafts SET updated_at = ? WHERE id = ?")
            .bind(to_rfc(now))
            .bind(draft.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(done.rows_affected() > 0)
    }
}

#[async_trait]
impl DraftRepository for SqliteStore {
    async fn insert_draft(&self, draft: &SaleDraft) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO sale_drafts (id, person_id, body_json, agent_id, agent_name, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(draft.id.as_str())
        .bind(draft.person_id.as_str())
        .bind(to_json(&draft.body)?)
        .bind(draft.agent_id.as_ref().map(TokenId::as_str))
        .bind(&draft.agent_name)
        .bind(to_rfc(draft.created_at))
        .bind(to_rfc(draft.updated_at))
        .execute(self.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn draft(
        &self,
        person: &PersonId,
        id: &DraftId,
    ) -> Result<Option<SaleDraft>, DomainError> {
        let row = sqlx::query("SELECT * FROM sale_drafts WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .fetch_optional(self.pool())
            .await
            .map_err(db)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let photos = self.photos_of(person).await?.remove(id.as_str());
        draft_from_row(&row, photos.unwrap_or_default()).map(Some)
    }

    async fn drafts(&self, person: &PersonId) -> Result<Vec<SaleDraft>, DomainError> {
        let rows = sqlx::query(
            "SELECT * FROM sale_drafts WHERE person_id = ? ORDER BY updated_at DESC, id DESC",
        )
        .bind(person.as_str())
        .fetch_all(self.pool())
        .await
        .map_err(db)?;
        let mut photos = self.photos_of(person).await?;
        rows.iter()
            .map(|row| {
                let mine = photos.remove(&text(row, "id")?).unwrap_or_default();
                draft_from_row(row, mine)
            })
            .collect()
    }

    async fn update_draft(
        &self,
        draft: &SaleDraft,
        read_at: OffsetDateTime,
    ) -> Result<bool, DomainError> {
        let done = sqlx::query(
            "UPDATE sale_drafts SET body_json = ?, updated_at = ?
             WHERE id = ? AND person_id = ? AND updated_at = ?",
        )
        .bind(to_json(&draft.body)?)
        .bind(to_rfc(draft.updated_at))
        .bind(draft.id.as_str())
        .bind(draft.person_id.as_str())
        .bind(to_rfc(read_at))
        .execute(self.pool())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() > 0)
    }

    async fn delete_draft(&self, person: &PersonId, id: &DraftId) -> Result<bool, DomainError> {
        let done = sqlx::query("DELETE FROM sale_drafts WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .execute(self.pool())
            .await
            .map_err(db)?;
        Ok(done.rows_affected() > 0)
    }

    async fn add_draft_photo(
        &self,
        draft: &DraftId,
        photo: &DraftPhoto,
        jpeg: &[u8],
        now: OffsetDateTime,
    ) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        sqlx::query(
            "INSERT INTO draft_photos (id, draft_id, jpeg, width, height, by_agent, origin, added_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(photo.id.as_str())
        .bind(draft.as_str())
        .bind(jpeg)
        .bind(photo.width)
        .bind(photo.height)
        .bind(photo.by_agent)
        .bind(photo.origin.map(PhotoOrigin::as_str))
        .bind(to_rfc(now))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        sqlx::query("UPDATE sale_drafts SET updated_at = ? WHERE id = ?")
            .bind(to_rfc(now))
            .bind(draft.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    async fn draft_photo(
        &self,
        person: &PersonId,
        draft: &DraftId,
        id: &PhotoId,
    ) -> Result<Option<Vec<u8>>, DomainError> {
        sqlx::query(
            "SELECT p.jpeg FROM draft_photos p JOIN sale_drafts d ON d.id = p.draft_id
             WHERE p.id = ? AND p.draft_id = ? AND d.person_id = ?",
        )
        .bind(id.as_str())
        .bind(draft.as_str())
        .bind(person.as_str())
        .fetch_optional(self.pool())
        .await
        .map_err(db)?
        .map(|row| row.try_get("jpeg").map_err(db))
        .transpose()
    }

    async fn set_photo_origin(
        &self,
        draft: &DraftId,
        id: &PhotoId,
        origin: PhotoOrigin,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError> {
        self.change_photo(
            "UPDATE draft_photos SET origin = ? WHERE id = ? AND draft_id = ?",
            &[origin.as_str(), id.as_str(), draft.as_str()],
            draft,
            now,
        )
        .await
    }

    async fn delete_draft_photo(
        &self,
        draft: &DraftId,
        id: &PhotoId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError> {
        self.change_photo(
            "DELETE FROM draft_photos WHERE id = ? AND draft_id = ?",
            &[id.as_str(), draft.as_str()],
            draft,
            now,
        )
        .await
    }
}
