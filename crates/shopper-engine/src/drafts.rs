//! Drafts of what the person wants to sell. An agent writes and changes them;
//! only the person confirms a fact or says where a photo is from. Nothing
//! here reaches a store: the person takes a ready draft there by hand.

use shopper_domain::auth::{Principal, Scope, TokenRecord};
use shopper_domain::drafts::{
    DraftBody, DraftPatch, DraftPhoto, FactKind, PhotoOrigin, SaleDraft, MAX_DRAFTS, MAX_PHOTOS,
};
use shopper_domain::{DomainError, DraftId, ErrorCode, PhotoId};
use time::OffsetDateTime;

use crate::activity::Fact;
use crate::error::EngineError;
use crate::{photos, Engine};

/// An open photo takes a good part of the memory of a small server.
static ONE_PHOTO: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn no_draft() -> EngineError {
    EngineError::coded(ErrorCode::NotFound, "draft not found")
}

fn too_many(message: String) -> EngineError {
    EngineError::coded(ErrorCode::LimitExceeded, message)
}

fn suffix() -> String {
    ulid::Ulid::new().to_string()
}

impl Engine {
    /// The agent that writes, or `None` for the person at the page.
    async fn draft_writer(
        &self,
        principal: &Principal,
    ) -> Result<Option<TokenRecord>, EngineError> {
        let agent = self.agent_of(principal).await?;
        let scope = match agent {
            Some(_) => Scope::DraftsWrite,
            // A personal token has no scope for drafts; this is the one of
            // the other things a person keeps here.
            None => Scope::FavoritesWrite,
        };
        principal.require(scope).map_err(EngineError::from)?;
        Ok(agent)
    }

    pub async fn sale_drafts(&self, principal: &Principal) -> Result<Vec<SaleDraft>, EngineError> {
        self.draft_writer(principal).await?;
        self.repo
            .drafts(&principal.person_id)
            .await
            .map_err(EngineError::from)
    }

    pub async fn sale_draft(
        &self,
        principal: &Principal,
        id: &DraftId,
    ) -> Result<SaleDraft, EngineError> {
        self.draft_writer(principal).await?;
        self.draft_of(principal, id).await
    }

    async fn draft_of(
        &self,
        principal: &Principal,
        id: &DraftId,
    ) -> Result<SaleDraft, EngineError> {
        self.repo
            .draft(&principal.person_id, id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(no_draft)
    }

    pub async fn create_sale_draft(
        &self,
        principal: &Principal,
        patch: DraftPatch,
    ) -> Result<SaleDraft, EngineError> {
        let agent = self.draft_writer(principal).await?;
        let kept = self
            .repo
            .drafts(&principal.person_id)
            .await
            .map_err(EngineError::from)?;
        if kept.len() >= MAX_DRAFTS {
            return Err(too_many(format!(
                "a person keeps at most {MAX_DRAFTS} drafts; delete one first"
            )));
        }
        self.price_fits(&patch)?;
        let mut body = DraftBody::default();
        body.apply(patch, agent.is_none())
            .map_err(EngineError::from)?;
        let now = self.now();
        let draft = SaleDraft {
            id: DraftId::from_suffix(&suffix()).map_err(EngineError::from)?,
            person_id: principal.person_id.clone(),
            body,
            photos: Vec::new(),
            agent_name: agent.as_ref().map(|agent| agent.label.clone()),
            agent_id: agent.map(|agent| agent.id),
            created_at: now,
            updated_at: now,
        };
        self.repo
            .insert_draft(&draft)
            .await
            .map_err(EngineError::from)?;
        self.note_draft(&draft, draft.agent_name.as_deref(), "draft.create")
            .await;
        Ok(draft)
    }

    async fn note_draft(&self, draft: &SaleDraft, agent: Option<&str>, operation: &str) {
        self.record(Fact {
            person: &draft.person_id,
            agent,
            operation,
            target: Some(draft.id.as_str()),
            source: None,
            result: "ok",
        })
        .await;
    }

    /// Changes a draft. `seen` is the change the page was drawn from: what
    /// somebody wrote since is not lost under it.
    pub async fn update_sale_draft(
        &self,
        principal: &Principal,
        id: &DraftId,
        patch: DraftPatch,
        seen: Option<OffsetDateTime>,
    ) -> Result<SaleDraft, EngineError> {
        let agent = self.draft_writer(principal).await?;
        self.price_fits(&patch)?;
        let mut draft = self.draft_of(principal, id).await?;
        if seen.is_some_and(|seen| seen != draft.updated_at) {
            return Err(changed());
        }
        draft
            .body
            .apply(patch, agent.is_none())
            .map_err(EngineError::from)?;
        self.keep_draft(draft).await
    }

    /// One currency, so that a draft stands beside the prices of the stores.
    fn price_fits(&self, patch: &DraftPatch) -> Result<(), EngineError> {
        let currency = &self.config.default_currency;
        match &patch.price {
            Some(price) if price.currency() != currency => Err(EngineError::coded(
                ErrorCode::UnsupportedCurrency,
                format!("the price of a draft is in {}", currency.code()),
            )),
            _ => Ok(()),
        }
    }

    async fn keep_draft(&self, mut draft: SaleDraft) -> Result<SaleDraft, EngineError> {
        let read_at = std::mem::replace(&mut draft.updated_at, self.now());
        let kept = self
            .repo
            .update_draft(&draft, read_at)
            .await
            .map_err(EngineError::from)?;
        if kept {
            Ok(draft)
        } else {
            Err(changed())
        }
    }

    /// The person says that a fact is so. No agent does.
    pub async fn confirm_draft_fact(
        &self,
        principal: &Principal,
        id: &DraftId,
        kind: FactKind,
        value: &str,
    ) -> Result<SaleDraft, EngineError> {
        self.person_writes(principal).await?;
        let mut draft = self.draft_of(principal, id).await?;
        if !draft.body.confirm(kind, value) {
            return Err(changed());
        }
        self.keep_draft(draft).await
    }

    async fn person_writes(&self, principal: &Principal) -> Result<(), EngineError> {
        match self.draft_writer(principal).await? {
            Some(_) => Err(EngineError::from(DomainError::Forbidden)),
            None => Ok(()),
        }
    }

    /// An agent takes away only a draft it began.
    pub async fn delete_sale_draft(
        &self,
        principal: &Principal,
        id: &DraftId,
    ) -> Result<(), EngineError> {
        let agent = self.draft_writer(principal).await?;
        let draft = self.draft_of(principal, id).await?;
        if let Some(agent) = &agent {
            if draft.agent_id.as_ref() != Some(&agent.id) {
                return Err(EngineError::coded(
                    ErrorCode::Forbidden,
                    "this draft was begun by the person or by another agent; the person deletes it on the page Vender",
                ));
            }
        }
        self.repo
            .delete_draft(&principal.person_id, id)
            .await
            .map_err(EngineError::from)?;
        let agent = agent.map(|agent| agent.label);
        self.note_draft(&draft, agent.as_deref(), "draft.delete")
            .await;
        Ok(())
    }

    /// Keeps a photo. One an agent sends waits until the person looked at it.
    pub async fn add_draft_photo(
        &self,
        principal: &Principal,
        id: &DraftId,
        file: Vec<u8>,
        origin: Option<PhotoOrigin>,
    ) -> Result<DraftPhoto, EngineError> {
        let agent = self.draft_writer(principal).await?;
        let draft = self.draft_of(principal, id).await?;
        if draft.photos.len() >= MAX_PHOTOS {
            return Err(too_many(format!(
                "a draft has at most {MAX_PHOTOS} photos; take one out first"
            )));
        }
        let photo = {
            let _turn = ONE_PHOTO.lock().await;
            tokio::task::spawn_blocking(move || photos::clean(&file))
                .await
                .map_err(|error| {
                    EngineError::coded(ErrorCode::InternalError, error.to_string())
                })??
        };
        let kept = DraftPhoto {
            id: PhotoId::from_suffix(&suffix()).map_err(EngineError::from)?,
            width: photo.width,
            height: photo.height,
            by_agent: agent.is_some(),
            origin: origin.filter(|_| agent.is_none()),
        };
        self.repo
            .add_draft_photo(id, &kept, &photo.jpeg, self.now())
            .await
            .map_err(EngineError::from)?;
        let agent = agent.map(|agent| agent.label);
        self.note_draft(&draft, agent.as_deref(), "draft.photo")
            .await;
        Ok(kept)
    }

    pub async fn draft_photo(
        &self,
        principal: &Principal,
        draft: &DraftId,
        id: &PhotoId,
    ) -> Result<Vec<u8>, EngineError> {
        self.draft_writer(principal).await?;
        self.repo
            .draft_photo(&principal.person_id, draft, id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(no_draft)
    }

    /// The person looked at a photo and says where it is from, or takes it out
    /// with `None`.
    pub async fn judge_draft_photo(
        &self,
        principal: &Principal,
        draft: &DraftId,
        id: &PhotoId,
        origin: Option<PhotoOrigin>,
    ) -> Result<(), EngineError> {
        self.person_writes(principal).await?;
        let draft = self.draft_of(principal, draft).await?;
        let now = self.now();
        let done = match origin {
            Some(origin) => self.repo.set_photo_origin(&draft.id, id, origin, now).await,
            None => self.repo.delete_draft_photo(&draft.id, id, now).await,
        };
        if done.map_err(EngineError::from)? {
            Ok(())
        } else {
            Err(no_draft())
        }
    }
}

fn changed() -> EngineError {
    EngineError::coded(
        ErrorCode::Conflict,
        "the draft was changed meanwhile; read it again",
    )
}
