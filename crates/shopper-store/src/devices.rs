//! Android devices, their pictures and the listings only their owner sees.

use async_trait::async_trait;
use shopper_domain::device_terms::StoreConsent;
use shopper_domain::devices::{person_scope, DeviceRecord, STATED_LINK};
use shopper_domain::ports::DeviceRepository;
use shopper_domain::{
    DeviceId, DomainError, ListingId, PersonId, PictureId, SourceId, ValidatedUrl,
};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;
use time::OffsetDateTime;

use crate::store::{db, from_json, from_rfc, from_rfc_opt, to_json, to_rfc, to_rfc_opt};
use crate::SqliteStore;

fn device_from_row(row: &SqliteRow) -> Result<DeviceRecord, DomainError> {
    Ok(DeviceRecord {
        id: DeviceId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
        person_id: PersonId::parse(row.try_get::<String, _>("person_id").map_err(db)?)?,
        name: row.try_get("name").map_err(db)?,
        token_hash: row.try_get("token_hash").map_err(db)?,
        paired_at: from_rfc(&row.try_get::<String, _>("paired_at").map_err(db)?)?,
        last_seen_at: from_rfc_opt(row.try_get("last_seen_at").map_err(db)?)?,
        apps: from_json(&row.try_get::<String, _>("apps_json").map_err(db)?)?,
        last_search: row
            .try_get::<Option<String>, _>("last_search_json")
            .map_err(db)?
            .map(|text| from_json(&text))
            .transpose()?,
    })
}

/// Gives the devices of a provisional profile to the person it became.
pub(crate) async fn move_devices(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    person: &PersonId,
    provisional: &PersonId,
) -> Result<(), DomainError> {
    for (sql, new, old) in [
        (
            "UPDATE devices SET person_id = ? WHERE person_id = ?",
            person.to_string(),
            provisional.to_string(),
        ),
        (
            "UPDATE device_pictures SET person_id = ? WHERE person_id = ?",
            person.to_string(),
            provisional.to_string(),
        ),
        // Where both have one, the person's own word stands.
        (
            "UPDATE OR IGNORE device_consents SET person_id = ? WHERE person_id = ?",
            person.to_string(),
            provisional.to_string(),
        ),
        (
            "UPDATE OR IGNORE listings SET scope_id = ? WHERE scope_id = ?",
            person_scope(person),
            person_scope(provisional),
        ),
    ] {
        sqlx::query(sql)
            .bind(new)
            .bind(old)
            .execute(&mut **tx)
            .await
            .map_err(db)?;
    }
    Ok(())
}

#[async_trait]
impl DeviceRepository for SqliteStore {
    async fn create_device(&self, device: &DeviceRecord) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO devices (id, person_id, name, token_hash, paired_at, last_seen_at, apps_json)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(device.id.as_str())
        .bind(device.person_id.as_str())
        .bind(&device.name)
        .bind(&device.token_hash)
        .bind(to_rfc(device.paired_at))
        .bind(to_rfc_opt(device.last_seen_at))
        .bind(to_json(&device.apps)?)
        .execute(self.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn all_devices(&self) -> Result<Vec<DeviceRecord>, DomainError> {
        sqlx::query("SELECT * FROM devices ORDER BY paired_at, id")
            .fetch_all(self.pool())
            .await
            .map_err(db)?
            .iter()
            .map(device_from_row)
            .collect()
    }

    async fn update_device(&self, device: &DeviceRecord) -> Result<(), DomainError> {
        sqlx::query(
            "UPDATE devices SET last_seen_at = ?, apps_json = ?, last_search_json = ? WHERE id = ?",
        )
        .bind(to_rfc_opt(device.last_seen_at))
        .bind(to_json(&device.apps)?)
        .bind(device.last_search.as_ref().map(to_json).transpose()?)
        .bind(device.id.as_str())
        .execute(self.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn delete_device(&self, person: &PersonId, id: &DeviceId) -> Result<bool, DomainError> {
        let done = sqlx::query("DELETE FROM devices WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .execute(self.pool())
            .await
            .map_err(db)?;
        Ok(done.rows_affected() > 0)
    }

    async fn all_consents(&self) -> Result<Vec<StoreConsent>, DomainError> {
        sqlx::query("SELECT * FROM device_consents ORDER BY person_id, source_id")
            .fetch_all(self.pool())
            .await
            .map_err(db)?
            .iter()
            .map(|row| {
                let text = |name: &str| row.try_get::<String, _>(name).map_err(db);
                Ok(StoreConsent {
                    person_id: PersonId::parse(text("person_id")?)?,
                    app: SourceId::parse(text("source_id")?)?,
                    terms_read_on: text("terms_read_on")?,
                    given_at: from_rfc(&text("given_at")?)?,
                    stop: row
                        .try_get::<Option<String>, _>("stop_json")
                        .map_err(db)?
                        .map(|text| from_json(&text))
                        .transpose()?,
                })
            })
            .collect()
    }

    async fn put_consent(&self, consent: &StoreConsent) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT OR REPLACE INTO device_consents
             (person_id, source_id, terms_read_on, given_at, stop_json) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(consent.person_id.as_str())
        .bind(consent.app.as_str())
        .bind(&consent.terms_read_on)
        .bind(to_rfc(consent.given_at))
        .bind(consent.stop.as_ref().map(to_json).transpose()?)
        .execute(self.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn set_consent_stop(&self, consent: &StoreConsent) -> Result<bool, DomainError> {
        let done = sqlx::query(
            "UPDATE device_consents SET stop_json = ?
             WHERE person_id = ? AND source_id = ? AND given_at = ?",
        )
        .bind(consent.stop.as_ref().map(to_json).transpose()?)
        .bind(consent.person_id.as_str())
        .bind(consent.app.as_str())
        .bind(to_rfc(consent.given_at))
        .execute(self.pool())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() > 0)
    }

    async fn delete_consent(&self, person: &PersonId, app: &SourceId) -> Result<bool, DomainError> {
        let done = sqlx::query("DELETE FROM device_consents WHERE person_id = ? AND source_id = ?")
            .bind(person.as_str())
            .bind(app.as_str())
            .execute(self.pool())
            .await
            .map_err(db)?;
        Ok(done.rows_affected() > 0)
    }

    async fn listing_scope(&self, id: &ListingId) -> Result<Option<String>, DomainError> {
        sqlx::query("SELECT scope_id FROM listings WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(self.pool())
            .await
            .map_err(db)?
            .map(|row| row.try_get("scope_id").map_err(db))
            .transpose()
    }

    async fn set_listing_link(
        &self,
        id: &ListingId,
        url: &ValidatedUrl,
    ) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        sqlx::query("UPDATE listings SET canonical_url = ? WHERE id = ?")
            .bind(url.as_str())
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        sqlx::query(
            "UPDATE listing_observations SET url = ?, attributes_json = json_remove(attributes_json, ?)
             WHERE id = (SELECT id FROM listing_observations WHERE listing_id = ?
                         ORDER BY observed_at DESC, rowid DESC LIMIT 1)",
        )
        .bind(url.as_str())
        .bind(format!("$.\"{STATED_LINK}\""))
        .bind(id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    async fn put_picture(
        &self,
        id: &PictureId,
        person: &PersonId,
        jpeg: &[u8],
        now: OffsetDateTime,
        expires_at: OffsetDateTime,
    ) -> Result<(), DomainError> {
        sqlx::query("DELETE FROM device_pictures WHERE expires_at <= ?")
            .bind(to_rfc(now))
            .execute(self.pool())
            .await
            .map_err(db)?;
        sqlx::query(
            "INSERT INTO device_pictures (id, person_id, jpeg, expires_at) VALUES (?, ?, ?, ?)",
        )
        .bind(id.as_str())
        .bind(person.as_str())
        .bind(jpeg)
        .bind(to_rfc(expires_at))
        .execute(self.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn picture(
        &self,
        person: &PersonId,
        id: &PictureId,
        now: OffsetDateTime,
    ) -> Result<Option<Vec<u8>>, DomainError> {
        sqlx::query(
            "SELECT jpeg FROM device_pictures WHERE id = ? AND person_id = ? AND expires_at > ?",
        )
        .bind(id.as_str())
        .bind(person.as_str())
        .bind(to_rfc(now))
        .fetch_optional(self.pool())
        .await
        .map_err(db)?
        .map(|row| row.try_get("jpeg").map_err(db))
        .transpose()
    }
}
