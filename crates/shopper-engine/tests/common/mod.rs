#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use shopper_domain::auth::{Principal, Scope};
use shopper_domain::device_terms::StoreTerms;
use shopper_engine::{Engine, EngineConfig, FixedClock};
use shopper_sources::fixture::FixtureFetcher;
use shopper_sources::Registry;
use shopper_store::SqliteStore;
use tempfile::{tempdir, TempDir};
use time::macros::datetime;
use time::OffsetDateTime;

/// The terms of the invented store.
pub const TERMS: &[StoreTerms] = &[StoreTerms {
    app: "loja-exemplo",
    read_on: "2026-12-01",
    says: &["Nada de leitura automática."],
    not_read: None,
    risk: "Perder a conta.",
    address: "https://loja-exemplo.example.invalid/termos",
}];

pub struct Harness {
    pub engine: Arc<Engine>,
    pub repo: Arc<SqliteStore>,
    pub clock: Arc<FixedClock>,
    pub _dir: TempDir,
    pub fixtures: PathBuf,
}

pub fn repo_fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

pub fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Copies the fixture tree into a temporary directory so tests can change
/// pages between watch runs without touching the repository fixtures.
pub fn temp_fixtures() -> (TempDir, PathBuf) {
    let dir = tempdir().unwrap();
    let root = dir.path().join("fixtures");
    copy_dir(&repo_fixtures(), &root);
    (dir, root)
}

pub fn build_registry(fixtures: &Path) -> Registry {
    let fetcher = Arc::new(FixtureFetcher::load(fixtures).unwrap());
    let mut registry = Registry::new();
    registry
        .load_dir(&fixtures.join("sources"), fetcher, true)
        .unwrap();
    registry
}

pub async fn harness_at(
    fixtures: PathBuf,
    start: OffsetDateTime,
    admin_token: Option<&str>,
) -> Harness {
    let dir = tempdir().unwrap();
    let repo = Arc::new(
        SqliteStore::open(&dir.path().join("shopper.db"))
            .await
            .unwrap(),
    );
    let clock = Arc::new(FixedClock::new(start));
    let registry = build_registry(&fixtures);
    let config = EngineConfig {
        admin_token: admin_token.map(str::to_owned),
        search_deadline_seconds: 5,
        watch_lease_seconds: 60,
        device_terms: TERMS,
        ..Default::default()
    };
    let engine = Engine::new(repo.clone(), Arc::new(registry), clock.clone(), config)
        .await
        .unwrap();
    Harness {
        engine,
        repo,
        clock,
        _dir: dir,
        fixtures,
    }
}

pub async fn harness() -> Harness {
    harness_at(repo_fixtures(), datetime!(2026-12-27 15:00 UTC), None).await
}

pub fn principal(name: &str) -> Principal {
    Principal {
        person_id: shopper_domain::PersonId::parse(name).unwrap(),
        scopes: Scope::ALL.to_vec(),
        token_id: None,
    }
}

/// Rebuilds the engine over the same database and clock with a fresh
/// registry from `fixtures` (simulates a restart or changed fixture routes).
pub async fn restart_with_fixtures(h: &Harness, fixtures: PathBuf) -> Arc<Engine> {
    let registry = build_registry(&fixtures);
    Engine::new(
        h.repo.clone(),
        Arc::new(registry),
        h.clock.clone(),
        EngineConfig {
            admin_token: None,
            search_deadline_seconds: 5,
            watch_lease_seconds: 60,
            device_terms: TERMS,
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

pub fn registry_descriptor(engine: &Engine, id: &str) -> shopper_domain::source::SourceDescriptor {
    let source_id = shopper_domain::SourceId::parse(id).unwrap();
    engine.registry().descriptor(&source_id).unwrap()
}
