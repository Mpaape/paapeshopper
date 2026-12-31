//! Source listing, enable/disable, probing and health.

use serde::{Deserialize, Serialize};
use shopper_domain::accounts::AccountState;
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::ports::{AuditEntry, SourceOutcome};
use shopper_domain::search::SortOrder;
use shopper_domain::source::{
    OperationName, ReadContext, SourceDescriptor, SourceHealth, SourceQuery,
};
use shopper_domain::{AuditId, ErrorCode, SourceId};

use crate::devices::Asker;
use crate::error::EngineError;
use crate::official::{is_personal, Connection};
use crate::{source_not_found, Engine};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceView {
    #[serde(flatten)]
    pub descriptor: SourceDescriptor,
    /// Effective state: manifest `enabled` (or operator override) AND an
    /// access basis that permits collection.
    pub enabled: bool,
    pub manifest_enabled: bool,
    pub override_enabled: Option<bool>,
    pub authorized: bool,
    pub executable_operations: Vec<OperationName>,
    pub fixture: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    pub health: Vec<SourceHealth>,
}

fn new_ulid(prefix: &str) -> String {
    format!(
        "{prefix}{}",
        ulid::Ulid::new().to_string().to_ascii_lowercase()
    )
}

/// What the catalogue says of a store, loaded or not.
#[derive(Debug, Clone, Deserialize)]
pub struct CatalogEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub group: String,
    /// `certified`, `blocked`, `candidate` or `awaiting_authorization`.
    pub status: String,
    #[serde(default)]
    pub certified_operations: Vec<String>,
    /// Why the store is not searched or comes turned off, for people.
    #[serde(default)]
    pub reason: String,
}

/// The catalogue, in the order its groups are shown.
pub fn catalog() -> &'static [CatalogEntry] {
    use std::sync::OnceLock;
    static CATALOG: OnceLock<Vec<CatalogEntry>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        #[derive(Deserialize)]
        struct File {
            candidates: Vec<CatalogEntry>,
        }
        let file: File = serde_json::from_str(include_str!("../../../catalog/candidates.json"))
            .expect("valid embedded catalog");
        file.candidates
    })
}

pub fn catalog_entry(id: &str) -> Option<&'static CatalogEntry> {
    catalog().iter().find(|entry| entry.id == id)
}

/// Group of the stores the catalogue does not know.
pub const OTHER_GROUP: &str = "Outras";

/// The groups in the order they are shown.
pub fn catalog_groups() -> Vec<&'static str> {
    let mut groups: Vec<&str> = Vec::new();
    for entry in catalog() {
        if !groups.contains(&entry.group.as_str()) {
            groups.push(&entry.group);
        }
    }
    groups.push(OTHER_GROUP);
    groups
}

fn tags_for(id: &SourceId) -> Vec<String> {
    catalog_entry(id.as_str()).map_or_else(Vec::new, |entry| entry.tags.clone())
}

impl SourceView {
    pub fn group(&self) -> &'static str {
        catalog_entry(self.descriptor.id.as_str()).map_or(OTHER_GROUP, |entry| entry.group.as_str())
    }

    /// The last time the store was asked it did not answer as it should.
    pub fn failing(&self) -> bool {
        self.health.iter().any(|health| {
            health.operation == OperationName::Search && health.last_error_code.is_some()
        })
    }

    pub fn matches_tags(&self, tags: &[&str]) -> bool {
        tags.is_empty() || self.tags.iter().any(|tag| tags.contains(&tag.as_str()))
    }
}

impl Engine {
    /// Restrict a tagged search to available stores, preserving explicit selections.
    pub async fn tagged_sources(
        &self,
        principal: &Principal,
        selected: &[SourceId],
        tags: &[&str],
    ) -> Result<Vec<SourceId>, EngineError> {
        // Only tools ask by tag, and a device does not answer them.
        Ok(self
            .sources_as(principal, Asker::Program)
            .await?
            .into_iter()
            .filter(|view| {
                view.enabled && view.executable_operations.contains(&OperationName::Search)
            })
            .filter(|view| selected.is_empty() || selected.contains(&view.descriptor.id))
            .filter(|view| view.matches_tags(tags))
            .map(|view| view.descriptor.id)
            .collect())
    }

    pub(crate) async fn effective_enabled(
        &self,
        descriptor: &SourceDescriptor,
    ) -> Result<bool, EngineError> {
        if !descriptor.policy.access_basis.permits_collection() {
            return Ok(false);
        }
        let override_value = self
            .repo
            .source_enabled_override(&descriptor.id)
            .await
            .map_err(EngineError::from)?;
        Ok(override_value.unwrap_or(descriptor.policy.enabled))
    }

    /// Whether anybody may read this store by its manifest. A store with an
    /// official API here has no other way in than a person's connection.
    pub(crate) async fn reads_openly(
        &self,
        descriptor: &SourceDescriptor,
    ) -> Result<bool, EngineError> {
        Ok(self.official_source().as_ref() != Some(&descriptor.id)
            && self.effective_enabled(descriptor).await?)
    }

    /// Whether this person may search the store by its own API or by its
    /// manifest. The devices are left out: they do not answer a program.
    pub(crate) async fn enabled_without_device(
        &self,
        descriptor: &SourceDescriptor,
        person: &shopper_domain::PersonId,
    ) -> Result<bool, EngineError> {
        match self.official_connection(person, &descriptor.id).await {
            // Without a connection there is no other way into this store.
            Some(connection) => Ok(connection == Connection::Connected),
            None => self.effective_enabled(descriptor).await,
        }
    }

    pub(crate) async fn effective_search_enabled(
        &self,
        descriptor: &SourceDescriptor,
        person: &shopper_domain::PersonId,
    ) -> Result<bool, EngineError> {
        let by_device = self.device_standing(person, &descriptor.id).is_some()
            && descriptor.policy.access_basis.permits_collection()
            && self
                .repo
                .source_enabled_override(&descriptor.id)
                .await
                .map_err(EngineError::from)?
                != Some(false);
        Ok(by_device || self.enabled_without_device(descriptor, person).await?)
    }

    /// Whether a device of this person can search in the store now; `None`
    /// when no device of theirs knows it.
    pub fn android_reachable(&self, principal: &Principal, id: &SourceId) -> Option<bool> {
        self.device_standing(&principal.person_id, id)
            .map(|standing| standing == crate::devices::Standing::Ready)
    }

    pub async fn sources_for(&self, principal: &Principal) -> Result<Vec<SourceView>, EngineError> {
        self.sources_as(principal, Asker::Person).await
    }

    /// The stores as a tool finds them: a device answers only a person who
    /// searches on the page, so what only it reads is off here.
    pub async fn sources_for_programs(
        &self,
        principal: &Principal,
    ) -> Result<Vec<SourceView>, EngineError> {
        self.sources_as(principal, Asker::Program).await
    }

    /// The stores a search made by a tool reaches now. One that asks for an
    /// account counts when the person has it connected.
    pub async fn stores_for_tools(
        &self,
        principal: &Principal,
    ) -> Result<Vec<SourceId>, EngineError> {
        let official = self.official_source();
        let accounts = self.list_accounts(principal).await?;
        Ok(self
            .sources_for_programs(principal)
            .await?
            .into_iter()
            .filter(|view| {
                let id = &view.descriptor.id;
                view.enabled
                    && view
                        .descriptor
                        .operation(OperationName::Search)
                        .is_some_and(|search| {
                            !search.auth.requires_account()
                                || official.as_ref() == Some(id)
                                || accounts.iter().any(|account| {
                                    account.source_id == *id
                                        && account.state == AccountState::Active
                                })
                        })
            })
            .map(|view| view.descriptor.id)
            .collect())
    }

    async fn sources_as(
        &self,
        principal: &Principal,
        asker: Asker,
    ) -> Result<Vec<SourceView>, EngineError> {
        let mut views = self.list_sources().await?;
        for view in &mut views {
            if self.official_source().as_ref() == Some(&view.descriptor.id)
                || asker == Asker::Person
                    && self
                        .device_standing(&principal.person_id, &view.descriptor.id)
                        .is_some()
            {
                view.enabled = self
                    .enabled_for(&view.descriptor, &principal.person_id, asker)
                    .await?;
                view.executable_operations = if view.enabled {
                    vec![OperationName::Search]
                } else {
                    Vec::new()
                };
            }
        }
        Ok(views)
    }

    async fn source_view(
        &self,
        descriptor: SourceDescriptor,
        health: Vec<SourceHealth>,
    ) -> Result<SourceView, EngineError> {
        let override_enabled = self
            .repo
            .source_enabled_override(&descriptor.id)
            .await
            .map_err(EngineError::from)?;
        let authorized = descriptor.policy.access_basis.permits_collection();
        let enabled = authorized && override_enabled.unwrap_or(descriptor.policy.enabled);
        let executable_operations = if enabled {
            descriptor
                .operations
                .iter()
                .map(|op| op.operation)
                .collect()
        } else {
            Vec::new()
        };
        let fixture = self.registry.is_fixture(&descriptor.id);
        let manifest_enabled = descriptor.policy.enabled;
        let mut tags = tags_for(&descriptor.id);
        for tag in &descriptor.tags {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
        Ok(SourceView {
            tags,
            descriptor,
            enabled,
            manifest_enabled,
            override_enabled,
            authorized,
            executable_operations,
            fixture,
            health,
        })
    }

    pub async fn list_sources(&self) -> Result<Vec<SourceView>, EngineError> {
        let health_rows = self
            .repo
            .source_health_all()
            .await
            .map_err(EngineError::from)?;
        let mut views = Vec::new();
        for descriptor in self.registry.descriptors() {
            let health = health_rows
                .iter()
                .filter(|h| h.source_id == descriptor.id)
                .cloned()
                .collect();
            views.push(self.source_view(descriptor, health).await?);
        }
        Ok(views)
    }

    pub async fn get_source(&self, id: &SourceId) -> Result<SourceView, EngineError> {
        let Some(descriptor) = self.registry.descriptor(id) else {
            return Err(source_not_found(id));
        };
        let health_rows = self
            .repo
            .source_health_all()
            .await
            .map_err(EngineError::from)?;
        let health = health_rows
            .into_iter()
            .filter(|h| &h.source_id == id)
            .collect();
        self.source_view(descriptor, health).await
    }

    /// Enables or disables a source. An operator can never enable an origin
    /// whose access basis does not permit collection (`AC-25`).
    pub async fn set_source_enabled(
        &self,
        principal: &Principal,
        id: &SourceId,
        enabled: bool,
    ) -> Result<SourceView, EngineError> {
        principal
            .require(Scope::AdminSources)
            .map_err(EngineError::from)?;
        let descriptor = self
            .registry
            .descriptor(id)
            .ok_or_else(|| source_not_found(id))?;
        if enabled && !descriptor.policy.access_basis.permits_collection() {
            return Err(EngineError::coded(
                ErrorCode::PolicyBlocked,
                "this source's access basis does not authorize collection; enabling is refused",
            ));
        }
        let now = self.now();
        self.repo
            .set_source_enabled(id, enabled, &principal.person_id, now)
            .await
            .map_err(EngineError::from)?;
        let entry = AuditEntry {
            id: AuditId::parse(new_ulid(AuditId::PREFIX)).map_err(EngineError::from)?,
            actor: principal.person_id.as_str().to_owned(),
            operation: if enabled {
                "source.enable"
            } else {
                "source.disable"
            }
            .to_owned(),
            target: Some(id.as_str().to_owned()),
            result: "ok".to_owned(),
            correlation_id: None,
            created_at: now,
        };
        self.repo
            .append_audit(&entry)
            .await
            .map_err(EngineError::from)?;
        self.get_source(id).await
    }

    /// Turns several stores on or off at once. The ones that may not be read
    /// stay as they are. Returns how many changed.
    pub async fn set_sources_enabled(
        &self,
        principal: &Principal,
        ids: &[SourceId],
        enabled: bool,
    ) -> Result<usize, EngineError> {
        principal
            .require(Scope::AdminSources)
            .map_err(EngineError::from)?;
        let mut changed = 0;
        for id in ids {
            let Some(descriptor) = self.registry.descriptor(id) else {
                continue;
            };
            if !descriptor.policy.access_basis.permits_collection()
                || self.effective_enabled(&descriptor).await? == enabled
            {
                continue;
            }
            self.set_source_enabled(principal, id, enabled).await?;
            changed += 1;
        }
        Ok(changed)
    }

    /// Controlled test of a source with the configured transport. Records the
    /// outcome in source health.
    pub async fn probe_source(
        &self,
        principal: &Principal,
        id: &SourceId,
    ) -> Result<SourceHealth, EngineError> {
        principal
            .require(Scope::AdminSources)
            .map_err(EngineError::from)?;
        let descriptor = self
            .registry
            .descriptor(id)
            .ok_or_else(|| source_not_found(id))?;
        if !descriptor.policy.access_basis.permits_collection() {
            return Err(EngineError::coded(
                ErrorCode::PolicyBlocked,
                "this source is not authorized for collection",
            ));
        }
        // The official API is asked with the person's own connection.
        let official = self.official_ready(&principal.person_id, id).await;
        if !official && !self.reads_openly(&descriptor).await? {
            return Err(EngineError::coded(
                ErrorCode::PolicyBlocked,
                "enable or connect the source before probing it",
            ));
        }
        let adapter = self
            .registry
            .adapter(id)
            .ok_or_else(|| source_not_found(id))?;
        let now = self.now();
        let ctx = ReadContext {
            now,
            person_id: Some(principal.person_id.clone()),
            account_id: None,
            correlation_id: format!("probe:{id}"),
            deadline: Some(now + time::Duration::seconds(20)),
        };
        let started = std::time::Instant::now();
        let probed = if official {
            let query = SourceQuery {
                text: "notebook".to_owned(),
                page: 1,
                min_price: None,
                max_price: None,
                condition: None,
                category: None,
                location: None,
                order: SortOrder::Relevance,
                limit: 1,
            };
            self.official_search(&principal.person_id, id, &query)
                .await
                .map(|_| ())
        } else {
            adapter.probe(&ctx).await.map(|_| ())
        };
        match probed {
            Ok(()) => {
                let outcome = SourceOutcome {
                    at: now,
                    ok: true,
                    error: None,
                    latency_ms: Some(started.elapsed().as_millis() as u64),
                    circuit_cooldown_seconds: self.config.circuit_cooldown_seconds,
                };
                let stored = self
                    .repo
                    .record_source_outcome(id, OperationName::Search, &outcome)
                    .await
                    .map_err(EngineError::from)?;
                Ok(stored)
            }
            Err(error) if official && is_personal(&error) => Err(EngineError::Source(error)),
            Err(error) => {
                let outcome = SourceOutcome {
                    at: now,
                    ok: false,
                    error: Some(error.clone()),
                    latency_ms: Some(started.elapsed().as_millis() as u64),
                    circuit_cooldown_seconds: self.config.circuit_cooldown_seconds,
                };
                let _ = self
                    .repo
                    .record_source_outcome(id, OperationName::Search, &outcome)
                    .await;
                Err(EngineError::Source(error))
            }
        }
    }
}

#[cfg(test)]
mod tag_tests {
    use super::*;

    #[test]
    fn every_candidate_has_tags_and_known_stores_are_classified() {
        for entry in catalog() {
            let id = SourceId::parse(&entry.id).unwrap();
            let tags = tags_for(&id);
            assert!(!tags.is_empty(), "{id}");
            assert!(tags.iter().all(|tag| !tag.contains('?')));
        }
        let tags = tags_for(&SourceId::parse("kabum").unwrap());
        assert!(tags.iter().any(|tag| tag == "Games"));
        assert!(tags.iter().any(|tag| tag == "Informática"));
    }
}
