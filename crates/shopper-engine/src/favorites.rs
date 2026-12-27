//! Favorites and collections. Everything is scoped to the person in the
//! engine, never in a front end.

use shopper_domain::auth::Principal;
use shopper_domain::ports::{Collection, Favorite, FavoriteView};
use shopper_domain::search::ListingCard;
use shopper_domain::{CollectionId, ErrorCode, ListingId};

use crate::error::EngineError;
use crate::Engine;

fn validate_note(note: Option<String>) -> Result<Option<String>, EngineError> {
    match note {
        None => Ok(None),
        Some(text) => {
            let clean = text.trim().to_owned();
            if clean.is_empty() {
                return Ok(None);
            }
            if clean.chars().count() > 500
                || clean
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t')
            {
                return Err(EngineError::coded(
                    ErrorCode::InvalidRequest,
                    "note must have at most 500 printable characters",
                ));
            }
            Ok(Some(clean))
        }
    }
}

fn validate_title(title: &str) -> Result<String, EngineError> {
    let clean = title.trim().to_owned();
    if clean.is_empty() || clean.chars().count() > 80 || clean.chars().any(|c| c.is_control()) {
        return Err(EngineError::coded(
            ErrorCode::InvalidRequest,
            "title must have 1 to 80 printable characters",
        ));
    }
    Ok(clean)
}

impl Engine {
    pub async fn add_favorite(
        &self,
        principal: &Principal,
        listing_id: &ListingId,
        note: Option<String>,
    ) -> Result<Favorite, EngineError> {
        let note = validate_note(note)?;
        if self
            .repo
            .get_listing_card(listing_id)
            .await
            .map_err(EngineError::from)?
            .is_none()
        {
            return Err(EngineError::coded(ErrorCode::NotFound, "listing not found"));
        }
        self.repo
            .add_favorite(
                &principal.person_id,
                listing_id,
                note.as_deref(),
                self.now(),
            )
            .await
            .map_err(EngineError::from)
    }

    pub async fn remove_favorite(
        &self,
        principal: &Principal,
        listing_id: &ListingId,
    ) -> Result<bool, EngineError> {
        self.repo
            .remove_favorite(&principal.person_id, listing_id)
            .await
            .map_err(EngineError::from)
    }

    pub async fn list_favorites(
        &self,
        principal: &Principal,
    ) -> Result<Vec<FavoriteView>, EngineError> {
        self.repo
            .list_favorites(&principal.person_id)
            .await
            .map_err(EngineError::from)
    }

    pub async fn create_collection(
        &self,
        principal: &Principal,
        title: &str,
    ) -> Result<Collection, EngineError> {
        let title = validate_title(title)?;
        self.repo
            .create_collection(&principal.person_id, &title, self.now())
            .await
            .map_err(EngineError::from)
    }

    pub async fn get_collection(
        &self,
        principal: &Principal,
        id: &CollectionId,
    ) -> Result<Collection, EngineError> {
        self.repo
            .get_collection(&principal.person_id, id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "collection not found"))
    }

    pub async fn list_collections(
        &self,
        principal: &Principal,
    ) -> Result<Vec<Collection>, EngineError> {
        self.repo
            .list_collections(&principal.person_id)
            .await
            .map_err(EngineError::from)
    }

    pub async fn rename_collection(
        &self,
        principal: &Principal,
        id: &CollectionId,
        title: &str,
    ) -> Result<Collection, EngineError> {
        let title = validate_title(title)?;
        self.repo
            .rename_collection(&principal.person_id, id, &title, self.now())
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "collection not found"))
    }

    pub async fn delete_collection(
        &self,
        principal: &Principal,
        id: &CollectionId,
    ) -> Result<bool, EngineError> {
        self.repo
            .delete_collection(&principal.person_id, id)
            .await
            .map_err(EngineError::from)
    }

    pub async fn add_collection_item(
        &self,
        principal: &Principal,
        collection_id: &CollectionId,
        listing_id: &ListingId,
    ) -> Result<bool, EngineError> {
        self.repo
            .add_collection_item(&principal.person_id, collection_id, listing_id, self.now())
            .await
            .map_err(EngineError::from)
    }

    pub async fn remove_collection_item(
        &self,
        principal: &Principal,
        collection_id: &CollectionId,
        listing_id: &ListingId,
    ) -> Result<bool, EngineError> {
        if self
            .repo
            .get_collection(&principal.person_id, collection_id)
            .await
            .map_err(EngineError::from)?
            .is_none()
        {
            return Err(EngineError::coded(
                ErrorCode::NotFound,
                "collection not found",
            ));
        }
        self.repo
            .remove_collection_item(&principal.person_id, collection_id, listing_id)
            .await
            .map_err(EngineError::from)
    }

    pub async fn list_collection_cards(
        &self,
        principal: &Principal,
        collection_id: &CollectionId,
    ) -> Result<Vec<ListingCard>, EngineError> {
        self.repo
            .list_collection_cards(&principal.person_id, collection_id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "collection not found"))
    }
}
