use std::collections::BTreeMap;

use shopper_domain::auth::{Scope, TokenRecord};
use shopper_domain::ports::{Repository, SourceOutcome};
use shopper_domain::search::{SearchFilters, SearchRequest, SearchRun, SearchState, SourceStatus};
use shopper_domain::source::OperationName;
use shopper_domain::watch::{
    listing_fingerprint, NewOccurrence, NewWatch, Watch, WatchCommit, WatchKind, WatchRule,
    WatchState, RULE_VERSION,
};
use shopper_domain::{
    Availability, Condition, Currency, ErrorCode, ListingDraft, ListingId, Money, PersonId,
    PriceKind, SearchId, SourceError, SourceId, TokenId, ValidatedUrl, WatchId,
};
use shopper_store::SqliteStore;
use tempfile::tempdir;
use time::macros::datetime;
use time::OffsetDateTime;

fn now() -> OffsetDateTime {
    datetime!(2026-12-27 15:00 UTC)
}

fn brl(cents: i64) -> Money {
    Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()
}

fn source() -> SourceId {
    SourceId::parse("loja-exemplo").unwrap()
}

fn person(name: &str) -> PersonId {
    PersonId::parse(name).unwrap()
}

fn draft(native_id: &str, price: Option<i64>) -> ListingDraft {
    ListingDraft {
        native_id: native_id.into(),
        title: format!("Console {native_id}"),
        url: ValidatedUrl::parse(&format!("https://example.invalid/item/{native_id}")).unwrap(),
        price: price.map(brl),
        price_kind: if price.is_some() {
            PriceKind::Fixed
        } else {
            PriceKind::Unknown
        },
        installments: None,
        condition: Condition::Used,
        condition_raw: Some("Usado".into()),
        availability: Availability::Available,
        availability_raw: Some("Disponível".into()),
        description: Some("Descrição".into()),
        image_url: None,
        gallery: Vec::new(),
        previous_price: None,
        shipping: None,
        seller: Some(shopper_domain::Seller {
            name: Some("Loja Exemplo".into()),
            public_id: None,
        }),
        location: Some(shopper_domain::Location {
            city: Some("Rio de Janeiro".into()),
            state: Some("RJ".into()),
            country: None,
            postal_code: None,
        }),
        category: Some("Games".into()),
        published_at: None,
        attributes: BTreeMap::from([("voltagem".to_string(), "127V".to_string())]),
        variant_key: None,
        gtin: None,
        provenance: vec![],
    }
}

async fn open() -> (tempfile::TempDir, SqliteStore) {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("shopper.db"))
        .await
        .unwrap();
    (dir, store)
}

#[test]
fn money_helper_is_positive() {
    assert_eq!(brl(100).minor_units(), 100);
}

#[tokio::test]
async fn listing_image_url_is_persisted_and_returned_on_the_card() {
    let (_dir, store) = open().await;
    let mut with_image = draft("snes-com-imagem", Some(109_990));
    with_image.image_url =
        Some(ValidatedUrl::parse("https://images.example.invalid/snes.jpg").unwrap());
    let recorded = store
        .record_listing(
            &source(),
            "public",
            &with_image,
            now(),
            "loja-exemplo@0.1.0",
        )
        .await
        .unwrap();
    assert_eq!(
        recorded.card.image_url.as_ref().map(ValidatedUrl::as_str),
        Some("https://images.example.invalid/snes.jpg")
    );
    let fetched = store
        .get_listing_detail(&recorded.listing_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        fetched.card.image_url.as_ref().map(ValidatedUrl::as_str),
        Some("https://images.example.invalid/snes.jpg")
    );
}

#[tokio::test]
async fn record_listing_dedups_by_source_native_scope_and_keeps_price_history() {
    let (_dir, store) = open().await;
    let first = store
        .record_listing(
            &source(),
            "public",
            &draft("snes-1", Some(109_990)),
            now(),
            "loja-exemplo@0.1.0",
        )
        .await
        .unwrap();
    assert!(first.created);
    let later = now() + time::Duration::minutes(10);
    let second = store
        .record_listing(
            &source(),
            "public",
            &draft("snes-1", Some(99_990)),
            later,
            "loja-exemplo@0.1.0",
        )
        .await
        .unwrap();
    assert!(!second.created);
    assert_eq!(first.listing_id, second.listing_id);
    assert_eq!(second.card.price.as_ref().unwrap().minor_units(), 99_990);
    assert_eq!(second.card.first_seen_at, now());
    assert_eq!(second.card.last_seen_at, later);
    let prices = store.listing_prices(&first.listing_id).await.unwrap();
    assert_eq!(prices.len(), 2);
    assert_eq!(prices[0].minor_units, 109_990);
    assert_eq!(prices[1].minor_units, 99_990);

    // Another scope is another listing, not a collision.
    let other_scope = store
        .record_listing(
            &source(),
            "account-x",
            &draft("snes-1", None),
            later,
            "loja-exemplo@0.1.0",
        )
        .await
        .unwrap();
    assert!(other_scope.created);
    assert_ne!(other_scope.listing_id, first.listing_id);
    assert!(other_scope.card.price.is_none());

    let detail = store
        .get_listing_detail(&first.listing_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        detail.attributes.get("voltagem").map(String::as_str),
        Some("127V")
    );
    assert_eq!(
        detail.card.seller.unwrap().name.as_deref(),
        Some("Loja Exemplo")
    );

    // A failed refresh marks the current observation stale without marking it sold/removed.
    store
        .mark_listing_refresh_failed(&first.listing_id, later + time::Duration::minutes(1))
        .await
        .unwrap();
    let card = store
        .get_listing_card(&first.listing_id)
        .await
        .unwrap()
        .unwrap();
    assert!(card.stale);
    assert_eq!(card.availability, Availability::Available);
    assert_eq!(card.price.as_ref().unwrap().minor_units(), 99_990);
}

#[tokio::test]
async fn favorites_are_idempotent_and_owned_by_person() {
    let (_dir, store) = open().await;
    let record = store
        .record_listing(
            &source(),
            "public",
            &draft("snes-1", Some(20_000)),
            now(),
            "v1",
        )
        .await
        .unwrap();
    let ana = person("ana");
    let rui = person("rui");

    let a1 = store
        .add_favorite(&ana, &record.listing_id, Some("para coleção"), now())
        .await
        .unwrap();
    let a2 = store
        .add_favorite(&ana, &record.listing_id, None, now())
        .await
        .unwrap();
    assert_eq!(a1.id, a2.id);
    assert!(store
        .get_favorite(&rui, &record.listing_id)
        .await
        .unwrap()
        .is_none());
    assert!(store.list_favorites(&rui).await.unwrap().is_empty());
    let views = store.list_favorites(&ana).await.unwrap();
    assert_eq!(views.len(), 1);
    assert!(views[0].card.is_some());

    // Collections are private too.
    let col = store
        .create_collection(&ana, "RetroGaming", now())
        .await
        .unwrap();
    assert!(store.get_collection(&rui, &col.id).await.unwrap().is_none());
    assert_eq!(
        store
            .add_collection_item(&rui, &col.id, &record.listing_id, now())
            .await,
        Err(shopper_domain::DomainError::NotFound)
    );
    assert!(store
        .add_collection_item(&ana, &col.id, &record.listing_id, now())
        .await
        .unwrap());
    assert!(!store
        .add_collection_item(&ana, &col.id, &record.listing_id, now())
        .await
        .unwrap());
    assert_eq!(
        store
            .list_collection_cards(&ana, &col.id)
            .await
            .unwrap()
            .unwrap()
            .len(),
        1
    );
    assert!(store
        .list_collection_cards(&rui, &col.id)
        .await
        .unwrap()
        .is_none());
    assert!(!store.delete_collection(&rui, &col.id).await.unwrap());

    // Removing twice is idempotent.
    assert!(store
        .remove_favorite(&ana, &record.listing_id)
        .await
        .unwrap());
    assert!(!store
        .remove_favorite(&ana, &record.listing_id)
        .await
        .unwrap());
    // Unknown listing cannot be favorited.
    let missing = ListingId::parse("lst_01j00000000000000000000000").unwrap();
    assert_eq!(
        store.add_favorite(&ana, &missing, None, now()).await,
        Err(shopper_domain::DomainError::NotFound)
    );
}

#[tokio::test]
async fn search_runs_keep_request_results_and_cancel_state() {
    let (_dir, store) = open().await;
    let ana = person("ana");
    let record = store
        .record_listing(
            &source(),
            "public",
            &draft("snes-1", Some(20_000)),
            now(),
            "v1",
        )
        .await
        .unwrap();
    let request = SearchRequest {
        query: "snes".into(),
        sources: vec![source()],
        filters: SearchFilters::default(),
        order: Default::default(),
        limit: None,
    }
    .validated()
    .unwrap();
    let run = SearchRun {
        id: SearchId::parse(format!("srch_{}", "01j0000000000000000000000a")).unwrap(),
        person_id: ana.clone(),
        request: request.clone(),
        state: SearchState::Queued,
        created_at: now(),
        deadline_at: now() + time::Duration::seconds(20),
        finished_at: None,
        excluded: BTreeMap::new(),
        applied_filters: vec![],
        unsupported_filters: vec![],
    };
    let status = SourceStatus::pending(source());
    store
        .create_search_run(&run, std::slice::from_ref(&status))
        .await
        .unwrap();
    let loaded = store.get_search_run(&run.id).await.unwrap().unwrap();
    assert_eq!(loaded.request, request);
    assert_eq!(loaded.state, SearchState::Queued);

    store
        .replace_search_results(&run.id, std::slice::from_ref(&record.listing_id))
        .await
        .unwrap();
    let cards = store.search_cards(&run.id).await.unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].listing_id, record.listing_id);

    store
        .finish_search_run(
            &run.id,
            SearchState::Complete,
            now() + time::Duration::seconds(1),
            &["price_max".into()],
            &[],
            &BTreeMap::from([("excluded_unknown_price".to_string(), 1)]),
        )
        .await
        .unwrap();
    let loaded = store.get_search_run(&run.id).await.unwrap().unwrap();
    assert_eq!(loaded.state, SearchState::Complete);
    assert_eq!(loaded.excluded.get("excluded_unknown_price"), Some(&1));
    // A finished search can no longer be cancelled.
    assert!(!store.cancel_search_run(&run.id, now()).await.unwrap());

    store
        .add_search_history(&ana, &request, now())
        .await
        .unwrap();
    store
        .add_search_history(&person("rui"), &request, now())
        .await
        .unwrap();
    assert_eq!(store.list_search_history(&ana, 10).await.unwrap().len(), 1);
    let history = store.list_search_history(&ana, 10).await.unwrap();
    assert!(!store
        .delete_search_history_entry(&person("rui"), &history[0].id)
        .await
        .unwrap());
    assert!(store
        .delete_search_history_entry(&ana, &history[0].id)
        .await
        .unwrap());
    assert_eq!(store.clear_search_history(&ana).await.unwrap(), 0);
}

#[tokio::test]
async fn tokens_store_only_hashes_and_revoke_works() {
    let (_dir, store) = open().await;
    let ana = person("ana");
    let record = TokenRecord {
        kind: Default::default(),
        id: TokenId::parse("tok_01j0000000000000000000000a").unwrap(),
        person_id: ana.clone(),
        label: "cli".into(),
        token_hash: "hash-1".into(),
        scopes: vec![Scope::ListingsRead, Scope::FavoritesWrite],
        created_at: now(),
        last_used_at: None,
        revoked_at: None,
        expires_at: None,
    };
    store.create_token(&record).await.unwrap();
    let found = store.find_token_by_hash("hash-1").await.unwrap().unwrap();
    assert_eq!(found.scopes, record.scopes);
    assert!(store.list_tokens(&person("rui")).await.unwrap().is_empty());
    assert!(!store
        .revoke_token(&person("rui"), &record.id, now())
        .await
        .unwrap());
    assert!(store.revoke_token(&ana, &record.id, now()).await.unwrap());
    let found = store.find_token_by_hash("hash-1").await.unwrap().unwrap();
    assert!(!found.is_active());
    // Token record serialization never exposes the hash.
    assert!(!serde_json::to_string(&found).unwrap().contains("hash-1"));
}

#[tokio::test]
async fn idempotency_keys_are_scoped_and_first_write_wins() {
    let (_dir, store) = open().await;
    let ana = person("ana");
    let record = shopper_domain::ports::IdempotencyRecord {
        request_hash: "body-a".into(),
        status_code: 200,
        response_json: "{\"ok\":true}".into(),
    };
    assert!(store
        .get_idempotency(&ana, "add_favorite", "k1")
        .await
        .unwrap()
        .is_none());
    store
        .put_idempotency(&ana, "add_favorite", "k1", &record, now())
        .await
        .unwrap();
    // A second put with a different record does not overwrite the first.
    let other = shopper_domain::ports::IdempotencyRecord {
        request_hash: "body-b".into(),
        status_code: 409,
        response_json: "{}".into(),
    };
    store
        .put_idempotency(&ana, "add_favorite", "k1", &other, now())
        .await
        .unwrap();
    let stored = store
        .get_idempotency(&ana, "add_favorite", "k1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.request_hash, "body-a");
    assert!(!stored.is_pending());
    // An answered key is neither claimed again nor freed.
    assert!(!store
        .claim_idempotency(&ana, "add_favorite", "k1", "body-a", now())
        .await
        .unwrap());
    store
        .release_idempotency(&ana, "add_favorite", "k1")
        .await
        .unwrap();
    assert!(store
        .get_idempotency(&ana, "add_favorite", "k1")
        .await
        .unwrap()
        .is_some());
    assert!(store
        .get_idempotency(&person("rui"), "add_favorite", "k1")
        .await
        .unwrap()
        .is_none());
    assert!(store
        .get_idempotency(&ana, "remove_favorite", "k1")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn source_health_opens_circuit_after_three_failures_and_resets_on_success() {
    let (_dir, store) = open().await;
    let id = source();
    let failure = SourceOutcome {
        at: now(),
        ok: false,
        error: Some(SourceError::new(ErrorCode::UpstreamUnavailable, "down")),
        latency_ms: Some(10),
        circuit_cooldown_seconds: 900,
    };
    let h1 = store
        .record_source_outcome(&id, OperationName::Search, &failure)
        .await
        .unwrap();
    assert_eq!(h1.state, shopper_domain::source::HealthState::Degraded);
    assert_eq!(h1.consecutive_failures, 1);
    assert!(h1.circuit_open_until.is_none());
    store
        .record_source_outcome(&id, OperationName::Search, &failure)
        .await
        .unwrap();
    let h3 = store
        .record_source_outcome(&id, OperationName::Search, &failure)
        .await
        .unwrap();
    assert_eq!(h3.consecutive_failures, 3);
    assert_eq!(
        h3.circuit_open_until,
        Some(now() + time::Duration::seconds(900))
    );
    assert!(h3.circuit_open(now() + time::Duration::seconds(1)));
    assert!(!h3.circuit_open(now() + time::Duration::seconds(900)));

    let success = SourceOutcome {
        at: now() + time::Duration::seconds(20),
        ok: true,
        error: None,
        latency_ms: Some(5),
        circuit_cooldown_seconds: 900,
    };
    let healthy = store
        .record_source_outcome(&id, OperationName::Search, &success)
        .await
        .unwrap();
    assert_eq!(healthy.state, shopper_domain::source::HealthState::Healthy);
    assert_eq!(healthy.consecutive_failures, 0);
    assert!(healthy.circuit_open_until.is_none());
    assert_eq!(
        healthy.last_success_at,
        Some(now() + time::Duration::seconds(20))
    );

    // A blocked policy error sets Blocked, not just degraded.
    let blocked = SourceOutcome {
        at: now() + time::Duration::seconds(30),
        ok: false,
        error: Some(SourceError::new(ErrorCode::PolicyBlocked, "no")),
        latency_ms: None,
        circuit_cooldown_seconds: 900,
    };
    let h = store
        .record_source_outcome(&id, OperationName::Search, &blocked)
        .await
        .unwrap();
    assert_eq!(h.state, shopper_domain::source::HealthState::Blocked);
}

fn listing_watch(listing_id: ListingId, person_id: PersonId) -> Watch {
    let spec = NewWatch {
        kind: WatchKind::Listing,
        listing_id: Some(listing_id),
        query: None,
        rule: WatchRule::PriceBelow {
            target: brl(25_000),
            notify_first_below: true,
            rearm_hysteresis_bps: 0,
        },
        interval_seconds: Some(3600),
    }
    .validated()
    .unwrap();
    Watch {
        id: WatchId::parse("wat_01j0000000000000000000000a").unwrap(),
        person_id,
        kind: spec.kind,
        listing_id: spec.listing_id,
        query: spec.query,
        rule: spec.rule,
        rule_version: RULE_VERSION,
        interval_seconds: spec.interval_seconds.unwrap(),
        state: WatchState::Active,
        next_run_at: now(),
        last_run_at: None,
        last_success_at: None,
        baseline_at: None,
        created_at: now(),
        updated_at: now(),
    }
}

#[tokio::test]
async fn watch_commit_is_idempotent_and_writes_occurrence_with_outbox() {
    let (_dir, store) = open().await;
    let ana = person("ana");
    let record = store
        .record_listing(
            &source(),
            "public",
            &draft("snes-1", Some(24_000)),
            now(),
            "v1",
        )
        .await
        .unwrap();
    let watch = listing_watch(record.listing_id.clone(), ana.clone());
    store.create_watch(&watch).await.unwrap();

    let fingerprint = listing_fingerprint(
        &watch.id,
        "price_below",
        &record.listing_id,
        1,
        watch.rule_version,
    );
    let occurrence = NewOccurrence {
        fingerprint: fingerprint.clone(),
        event_kind: "price_below".into(),
        listing_id: record.listing_id.clone(),
        payload: serde_json::json!({"target_minor_units": 25000, "price_minor_units": 24000}),
    };
    let commit = WatchCommit {
        watch_id: watch.id.clone(),
        person_id: ana.clone(),
        state_json: "{\"below\":true,\"below_initialized\":true,\"cycle\":1}".into(),
        next_run_at: now() + time::Duration::hours(1),
        now: now(),
        success: true,
        occurrences: vec![occurrence.clone()],
    };
    let first = store.commit_listing_watch(&commit).await.unwrap();
    assert_eq!(first.len(), 1);
    // Re-running the same commit (crash replay) inserts nothing and duplicates nothing.
    let replay = store.commit_listing_watch(&commit).await.unwrap();
    assert!(replay.is_empty());

    let alerts = store.list_alerts(&ana, true, 10).await.unwrap();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].occurrence.fingerprint, fingerprint);
    assert!(alerts[0].card.is_some());
    assert_eq!(store.unread_alert_count(&ana).await.unwrap(), 1);
    assert!(store
        .list_alerts(&person("rui"), false, 10)
        .await
        .unwrap()
        .is_empty());

    // Outbox has exactly one row for the single logical occurrence.
    let outbox = store
        .claim_outbox(now() + time::Duration::seconds(1), 10)
        .await
        .unwrap();
    assert_eq!(outbox.len(), 1);
    assert_eq!(outbox[0].occurrence_id, first[0].id);
    store
        .mark_outbox_delivered(outbox[0].id, now() + time::Duration::seconds(2))
        .await
        .unwrap();
    assert!(store
        .claim_outbox(now() + time::Duration::seconds(3), 10)
        .await
        .unwrap()
        .is_empty());

    // Alert read is owner-scoped and idempotent.
    assert!(!store
        .mark_alert_read(&person("rui"), &first[0].id, now())
        .await
        .unwrap());
    assert!(store
        .mark_alert_read(&ana, &first[0].id, now())
        .await
        .unwrap());
    assert!(store
        .mark_alert_read(&ana, &first[0].id, now())
        .await
        .unwrap());
    assert_eq!(store.unread_alert_count(&ana).await.unwrap(), 0);

    let updated = store.get_watch(&ana, &watch.id).await.unwrap().unwrap();
    assert_eq!(updated.last_success_at, Some(now()));
    assert_eq!(updated.next_run_at, now() + time::Duration::hours(1));
    assert_eq!(
        store.watch_state(&watch.id).await.unwrap().as_deref(),
        Some("{\"below\":true,\"below_initialized\":true,\"cycle\":1}")
    );
}

#[tokio::test]
async fn due_watches_are_leased_once_and_delete_is_owner_scoped() {
    let (_dir, store) = open().await;
    let ana = person("ana");
    let record = store
        .record_listing(
            &source(),
            "public",
            &draft("snes-1", Some(24_000)),
            now(),
            "v1",
        )
        .await
        .unwrap();
    let watch = listing_watch(record.listing_id.clone(), ana.clone());
    store.create_watch(&watch).await.unwrap();

    let leased = store.lease_due_watches(now(), 60, 10).await.unwrap();
    assert_eq!(leased.len(), 1);
    // A second worker gets nothing while the lease is active.
    assert!(store
        .lease_due_watches(now() + time::Duration::seconds(30), 60, 10)
        .await
        .unwrap()
        .is_empty());
    // After the lease expires the watch can be leased again (crash recovery).
    assert_eq!(
        store
            .lease_due_watches(now() + time::Duration::seconds(61), 60, 10)
            .await
            .unwrap()
            .len(),
        1
    );

    assert!(!store.delete_watch(&person("rui"), &watch.id).await.unwrap());
    assert!(store.delete_watch(&ana, &watch.id).await.unwrap());
    assert!(store.get_watch(&ana, &watch.id).await.unwrap().is_none());
}

#[tokio::test]
async fn backup_and_restore_recover_personal_data() {
    // AC-27: favorites, watches, history, saved searches, alerts and outbox
    // survive a backup into a new database file.
    let (dir, store) = open().await;
    let ana = person("ana");
    let record = store
        .record_listing(
            &source(),
            "public",
            &draft("snes-1", Some(24_000)),
            now(),
            "v1",
        )
        .await
        .unwrap();
    store
        .add_favorite(&ana, &record.listing_id, Some("guardar"), now())
        .await
        .unwrap();
    let request = SearchRequest {
        query: "snes".into(),
        ..Default::default()
    }
    .validated()
    .unwrap();
    store
        .add_search_history(&ana, &request, now())
        .await
        .unwrap();
    store
        .create_saved_search(&ana, "SNES até 250", &request, now())
        .await
        .unwrap();
    let watch = listing_watch(record.listing_id.clone(), ana.clone());
    store.create_watch(&watch).await.unwrap();
    let commit = WatchCommit {
        watch_id: watch.id.clone(),
        person_id: ana.clone(),
        state_json: "{}".into(),
        next_run_at: now() + time::Duration::hours(1),
        now: now(),
        success: true,
        occurrences: vec![NewOccurrence {
            fingerprint: listing_fingerprint(&watch.id, "price_below", &record.listing_id, 1, 1),
            event_kind: "price_below".into(),
            listing_id: record.listing_id.clone(),
            payload: serde_json::json!({}),
        }],
    };
    store.commit_listing_watch(&commit).await.unwrap();
    let backup_path = dir.path().join("backup.db");
    store.backup_to(&backup_path).await.unwrap();
    assert!(store.backup_to(&backup_path).await.is_err());

    let restored = SqliteStore::open_existing(&backup_path).await.unwrap();
    assert_eq!(restored.list_favorites(&ana).await.unwrap().len(), 1);
    assert_eq!(restored.list_watches(&ana).await.unwrap().len(), 1);
    assert_eq!(
        restored.list_search_history(&ana, 10).await.unwrap().len(),
        1
    );
    assert_eq!(restored.list_saved_searches(&ana).await.unwrap().len(), 1);
    assert_eq!(
        restored.list_alerts(&ana, false, 10).await.unwrap().len(),
        1
    );
    assert_eq!(restored.claim_outbox(now(), 10).await.unwrap().len(), 1);
    let exported = restored.export_person(&ana).await.unwrap();
    assert_eq!(exported["favorites"].as_array().unwrap().len(), 1);
    assert_eq!(exported["watches"].as_array().unwrap().len(), 1);
    assert!(exported["alerts"].as_array().unwrap().len() == 1);
    assert!(exported["search_history"].as_array().unwrap().len() == 1);
    // Export of another person is empty, not somebody else's data.
    let rui_export = restored.export_person(&person("rui")).await.unwrap();
    assert!(rui_export["favorites"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn accounts_can_be_created_and_revoked_with_ownership() {
    let (_dir, store) = open().await;
    let ana = person("ana");
    let account = shopper_domain::accounts::SourceAccount {
        id: shopper_domain::AccountId::parse("acc_01j0000000000000000000000a").unwrap(),
        person_id: ana.clone(),
        source_id: source(),
        account_id: "conta-1".into(),
        identity_hint: Some("a***@example.invalid".into()),
        state: shopper_domain::accounts::AccountState::Active,
        last_validated_at: Some(now()),
        created_at: now(),
        updated_at: now(),
    };
    store.create_account(&account).await.unwrap();
    // A secret is kept in the vault table (ciphertext only).
    sqlx::query("INSERT INTO account_secrets (account_id, ciphertext, nonce, updated_at) VALUES (?, ?, ?, ?)")
        .bind(account.id.as_str())
        .bind(vec![1u8, 2, 3, 4])
        .bind(vec![9u8, 8, 7])
        .bind("2026-12-27T15:00:00Z")
        .execute(store.pool())
        .await
        .unwrap();
    // A private listing scoped to this account is cached separately.
    let private = store
        .record_listing(
            &source(),
            account.id.as_str(),
            &draft("privado-1", Some(10_000)),
            now(),
            "v1",
        )
        .await
        .unwrap();
    // Duplicate account for same person/source/account id is a conflict.
    assert!(matches!(
        store.create_account(&account).await,
        Err(shopper_domain::DomainError::Conflict(_))
    ));
    assert_eq!(store.list_accounts(&ana).await.unwrap().len(), 1);
    assert!(store
        .list_accounts(&person("rui"))
        .await
        .unwrap()
        .is_empty());
    assert!(!store
        .revoke_account(&person("rui"), &account.id, now())
        .await
        .unwrap());
    assert!(store
        .revoke_account(&ana, &account.id, now())
        .await
        .unwrap());
    let revoked = store.get_account(&ana, &account.id).await.unwrap().unwrap();
    assert_eq!(
        revoked.state,
        shopper_domain::accounts::AccountState::Revoked
    );
    // AC-10: revocation removes the secret and the private-scoped cache and
    // keeps public observations.
    let secrets: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM account_secrets WHERE account_id = ?")
            .bind(account.id.as_str())
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(secrets, 0);
    assert!(store
        .get_listing_card(&private.listing_id)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn different_variants_are_not_grouped_as_equal_prices() {
    // AC-04: 127 V and 220 V of the same model stay distinct listings, offers
    // and price histories.
    let (_dir, store) = open().await;
    let mut volt127 = draft("console-127", Some(30_000));
    volt127.variant_key = Some("127V".into());
    volt127.attributes = BTreeMap::from([("voltagem".to_string(), "127V".to_string())]);
    let mut volt220 = draft("console-220", Some(31_000));
    volt220.variant_key = Some("220V".into());
    volt220.attributes = BTreeMap::from([("voltagem".to_string(), "220V".to_string())]);

    let a = store
        .record_listing(&source(), "public", &volt127, now(), "v1")
        .await
        .unwrap();
    let b = store
        .record_listing(&source(), "public", &volt220, now(), "v1")
        .await
        .unwrap();
    assert_ne!(a.listing_id, b.listing_id);
    let a_detail = store
        .get_listing_detail(&a.listing_id)
        .await
        .unwrap()
        .unwrap();
    let b_detail = store
        .get_listing_detail(&b.listing_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a_detail.variant_key.as_deref(), Some("127V"));
    assert_eq!(b_detail.variant_key.as_deref(), Some("220V"));
    assert_eq!(a_detail.card.price.as_ref().unwrap().minor_units(), 30_000);
    assert_eq!(b_detail.card.price.as_ref().unwrap().minor_units(), 31_000);
    assert_eq!(store.listing_prices(&a.listing_id).await.unwrap().len(), 1);
    assert_eq!(store.listing_prices(&b.listing_id).await.unwrap().len(), 1);
}

#[tokio::test]
async fn secrets_are_initialized_once() {
    let (_dir, store) = open().await;
    let a = store.get_or_init_secret("cursor_key", 32).await.unwrap();
    let b = store.get_or_init_secret("cursor_key", 32).await.unwrap();
    assert_eq!(a.len(), 32);
    assert_eq!(a, b);
    let other = store.get_or_init_secret("another", 16).await.unwrap();
    assert_eq!(other.len(), 16);
    assert_ne!(a[..16], other[..]);
}

#[tokio::test]
async fn a_price_drop_is_a_fall_since_the_price_before_and_only_among_ones_own() {
    let (_dir, store) = open().await;
    let shop = SourceId::parse("loja-exemplo").unwrap();
    let at = datetime!(2026-12-27 12:00 UTC);
    let mut ids = Vec::new();
    for (native, prices) in [
        ("fell", vec![20_000, 15_000, 15_000]),
        ("rose", vec![15_000, 20_000]),
        ("still", vec![9_000, 9_000]),
    ] {
        let mut id = None;
        for (step, price) in prices.into_iter().enumerate() {
            let recorded = store
                .record_listing(
                    &shop,
                    "public",
                    &draft(native, Some(price)),
                    at + time::Duration::hours(step as i64),
                    "loja-exemplo@0.1.0",
                )
                .await
                .unwrap();
            id = Some(recorded.listing_id);
        }
        ids.push(id.unwrap());
    }
    for id in &ids {
        store
            .add_favorite(&person("ana"), id, None, at)
            .await
            .unwrap();
    }
    let drops = store.price_drops(&person("ana"), 10).await.unwrap();
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].card.listing_id, ids[0]);
    assert_eq!(drops[0].before.minor_units(), 20_000);
    assert_eq!(drops[0].before_at, at);
    assert!(store
        .price_drops(&person("bia"), 10)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn what_the_origin_states_about_price_delivery_and_photos_survives_the_store() {
    let (_dir, store) = open().await;
    let shop = SourceId::parse("loja-exemplo").unwrap();
    let mut stated = draft("stated", Some(7_500));
    stated.previous_price = Some(brl(10_000));
    stated.shipping = shopper_domain::Shipping::from_raw_label("Frete grátis");
    stated.gallery = vec![ValidatedUrl::parse("https://example.invalid/2.jpg").unwrap()];
    let recorded = store
        .record_listing(
            &shop,
            "public",
            &stated,
            datetime!(2026-12-27 12:00 UTC),
            "v",
        )
        .await
        .unwrap();
    assert_eq!(recorded.card.discount_percent(), Some(25));
    assert!(recorded.card.shipping.unwrap().free);
    let detail = store
        .get_listing_detail(&recorded.listing_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.gallery, stated.gallery);
}

#[tokio::test]
async fn linking_a_name_moves_what_was_kept_before_and_nothing_of_anybody_else() {
    let (_dir, store) = open().await;
    let shop = SourceId::parse("loja-exemplo").unwrap();
    let at = datetime!(2026-12-27 12:00 UTC);
    let mut ids = Vec::new();
    for native in ["a", "b"] {
        ids.push(
            store
                .record_listing(&shop, "public", &draft(native, Some(100)), at, "v")
                .await
                .unwrap()
                .listing_id,
        );
    }
    let (early, key, bia) = (person("paapeos:early"), person("key-of-ana"), person("bia"));
    for (who, id) in [
        (&early, &ids[0]),
        (&early, &ids[1]),
        (&key, &ids[0]),
        (&bia, &ids[1]),
    ] {
        store.add_favorite(who, id, None, at).await.unwrap();
    }
    assert_eq!(store.paapeos_person("ana").await.unwrap(), None);
    store
        .link_paapeos_person("ana", &key, &early, at)
        .await
        .unwrap();
    assert_eq!(
        store.paapeos_person("ana").await.unwrap(),
        Some(key.clone())
    );
    assert_eq!(store.list_favorites(&key).await.unwrap().len(), 2);
    assert!(store.list_favorites(&early).await.unwrap().is_empty());
    assert_eq!(store.list_favorites(&bia).await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_equal_answer_is_not_written_again_and_the_price_keeps_its_first_and_last_day() {
    let (_dir, store) = open().await;
    let shop = SourceId::parse("loja-exemplo").unwrap();
    let start = datetime!(2026-12-27 12:00 UTC);
    let day = |n: i64| start + time::Duration::days(n);
    let mut coded = draft("same", Some(5_000));
    coded.gtin = shopper_domain::product_code("7891129594487");
    let mut id = None;
    for n in 0..5 {
        let recorded = store
            .record_listing(&shop, "public", &coded, day(n), "v")
            .await
            .unwrap();
        assert_eq!(recorded.card.gtin.as_deref(), Some("07891129594487"));
        assert_eq!(recorded.card.observed_at, day(n));
        id = Some(recorded.listing_id);
    }
    let id = id.unwrap();
    let days = |prices: Vec<shopper_domain::Offer>| -> Vec<_> {
        prices.iter().map(|offer| offer.observed_at).collect()
    };
    let prices = store.listing_prices(&id).await.unwrap();
    assert_eq!(days(prices), [day(0), day(4)]);
    // Another price is another row, and what came before stays as it was.
    let mut cheaper = coded.clone();
    cheaper.price = Some(brl(4_000));
    store
        .record_listing(&shop, "public", &cheaper, day(5), "v")
        .await
        .unwrap();
    let prices = store.listing_prices(&id).await.unwrap();
    assert_eq!(days(prices), [day(0), day(4), day(5)]);
}

#[tokio::test]
async fn old_listings_nobody_kept_are_forgotten_and_the_others_stay() {
    let (_dir, store) = open().await;
    let shop = SourceId::parse("loja-exemplo").unwrap();
    let old = datetime!(2026-09-01 12:00 UTC);
    let recent = datetime!(2026-12-27 12:00 UTC);
    let mut ids = Vec::new();
    for (native, at) in [("old", old), ("kept", old), ("recent", recent)] {
        let recorded = store
            .record_listing(&shop, "public", &draft(native, Some(100)), at, "v")
            .await
            .unwrap();
        ids.push(recorded.listing_id);
    }
    store
        .add_favorite(&person("ana"), &ids[1], None, old)
        .await
        .unwrap();
    let before = datetime!(2026-10-01 0:00 UTC);
    assert_eq!(store.forget_old_listings(before, 100).await.unwrap(), 1);
    assert_eq!(store.forget_old_listings(before, 100).await.unwrap(), 0);
    let mut left = Vec::new();
    for id in &ids {
        left.push(store.get_listing_card(id).await.unwrap().is_some());
    }
    assert_eq!(left, [false, true, true]);
}
