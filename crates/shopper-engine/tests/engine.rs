mod common;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use common::{harness, harness_at, principal, repo_fixtures};
use shopper_domain::ports::Repository;
use shopper_domain::search::{
    ListingCard, SearchFilters, SearchRequest, SearchState, SortOrder, SourceRunState,
};
use shopper_domain::source::{
    AccessBasis, AuthKind, HealthState, OperationName, OperationSpec, ReadContext,
    ResolvedNativeKey, SourceAdapter, SourceDescriptor, SourceHealth, SourceKind, SourcePage,
    SourcePolicy, SourceQuery, SourceRegistry,
};
use shopper_domain::watch::{NewWatch, WatchKind, WatchRule};
use shopper_domain::{
    Availability, Condition, Currency, ErrorCode, ListingDraft, Money, PersonId, PriceKind,
    SourceError, SourceId, ValidatedUrl,
};
use shopper_engine::devices::Asker;
use shopper_engine::{Engine, EngineConfig};
use shopper_sources::Registry;
use time::macros::datetime;

fn brl(cents: i64) -> Money {
    Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()
}

fn source(id: &str) -> SourceId {
    SourceId::parse(id).unwrap()
}

fn request(query: &str, sources: &[&str]) -> SearchRequest {
    SearchRequest {
        query: query.into(),
        sources: sources.iter().map(|s| source(s)).collect(),
        filters: SearchFilters::default(),
        order: SortOrder::Relevance,
        limit: Some(25),
    }
}

async fn run_search(
    engine: &Arc<Engine>,
    who: &shopper_domain::auth::Principal,
    req: SearchRequest,
) -> shopper_domain::search::SearchPage {
    let run = engine.start_search(who, req).await.unwrap();
    let state = engine
        .wait_for_search(&run.id, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(state.is_terminal(), "search did not finish: {state:?}");
    engine
        .search_page(who, &run.id, None, Some(100))
        .await
        .unwrap()
}

// ---------------------------------------------------------------------------
// Search: filters, states, ordering, dedup, paging, ownership
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_filters_sorts_dedups_and_reports_every_state() {
    let h = harness().await;
    let ana = principal("ana");
    let req = SearchRequest {
        query: "snes original".into(),
        sources: vec![source("loja-exemplo"), source("classificados-exemplo")],
        filters: SearchFilters {
            max_price: Some(brl(25_000)),
            conditions: vec![Condition::Used],
            ..Default::default()
        },
        order: SortOrder::Relevance,
        limit: Some(25),
    };
    let page = run_search(&h.engine, &ana, req).await;

    assert_eq!(page.status, SearchState::Complete);
    assert!(page.sources.iter().all(|s| s.status == SourceRunState::Ok));
    // Both sources answered structurally.
    assert_eq!(
        page.total,
        3,
        "items: {:?}",
        page.items.iter().map(|c| &c.title).collect::<Vec<_>>()
    );
    let titles: Vec<&str> = page.items.iter().map(|c| c.title.as_str()).collect();
    // Relevance: titles with the phrase "snes ..." first; ties by published_at
    // then listing id. No duplicate snes-2 even though page 2 repeated it.
    assert!(titles.contains(&"SNES original completo"));
    assert!(titles.contains(&"SNES Original completo com manuais"));
    assert!(titles.contains(&"SNES usado com dois controles"));
    assert_eq!(
        page.items
            .iter()
            .filter(|c| c.title == "SNES usado com dois controles")
            .count(),
        1
    );
    assert_eq!(page.items[0].title, "SNES Original completo com manuais");
    assert_eq!(page.items[2].title, "SNES usado com dois controles");
    for card in &page.items {
        assert_eq!(card.condition, Condition::Used);
        assert!(card.price.as_ref().unwrap().minor_units() <= 25_000);
        assert_eq!(card.price_kind, PriceKind::Fixed);
    }
    // Unknown and out-of-range items are counted, never silently accepted.
    let excluded = &page.excluded;
    assert_eq!(
        excluded.get("excluded_unknown_price").copied(),
        Some(2),
        "{excluded:?}"
    );
    assert_eq!(
        excluded.get("excluded_price_out_of_range").copied(),
        Some(3),
        "{excluded:?}"
    );
    // Filters not enforced server-side are reported honestly, text is applied.
    assert!(page.applied_filters.contains(&"text".to_string()));
    assert!(page.unsupported_filters.contains(&"price_max".to_string()));
    assert!(page.unsupported_filters.contains(&"condition".to_string()));
    assert!(!page
        .unsupported_filters
        .iter()
        .any(|f| f == "order:relevance"));

    // The per-source statuses carry their own counts.
    let loja = page
        .sources
        .iter()
        .find(|s| s.source_id.as_str() == "loja-exemplo")
        .unwrap();
    let class = page
        .sources
        .iter()
        .find(|s| s.source_id.as_str() == "classificados-exemplo")
        .unwrap();
    assert_eq!(loja.count, 2);
    assert_eq!(class.count, 1);
    assert!(loja.latency_ms.is_some());
}

#[tokio::test]
async fn partial_results_keep_source_states_separate() {
    // AC-01: one source expires, another returns items: results arrive, states
    // stay separate, and the search is not declared complete.
    let h = harness().await;
    let ana = principal("ana");
    let req = request("snes", &["loja-exemplo", "fonte-expirada"]);
    let page = run_search(&h.engine, &ana, req).await;
    assert_eq!(page.status, SearchState::Partial);
    assert!(page.partial);
    assert!(!page.items.is_empty());
    let expired = page
        .sources
        .iter()
        .find(|s| s.source_id.as_str() == "fonte-expirada")
        .unwrap();
    assert_eq!(expired.status, SourceRunState::AuthRequired);
    assert_eq!(expired.error_code, Some(ErrorCode::AuthRequired));
    assert_eq!(expired.count, 0);
    let loja = page
        .sources
        .iter()
        .find(|s| s.source_id.as_str() == "loja-exemplo")
        .unwrap();
    assert_eq!(loja.status, SourceRunState::Ok);
}

#[tokio::test]
async fn all_sources_failing_is_never_empty_success() {
    // AC-28: every source failed -> state failed with reasons, never "no items".
    let h = harness().await;
    let ana = principal("ana");
    let page = run_search(&h.engine, &ana, request("snes", &["fonte-expirada"])).await;
    assert_eq!(page.status, SearchState::Failed);
    assert!(page.items.is_empty());
    assert_eq!(page.sources.len(), 1);
    assert_eq!(page.sources[0].status, SourceRunState::AuthRequired);
    assert!(page.sources[0].message.is_some());
}

#[tokio::test]
async fn unknown_price_listing_is_kept_without_ceiling_and_excluded_with_one() {
    // AC-02: a listing without price is shown with unknown price; a required
    // ceiling excludes it from eligible results and counts why.
    let h = harness().await;
    let ana = principal("ana");
    let all = run_search(&h.engine, &ana, request("snes", &["loja-exemplo"])).await;
    let unknown = all
        .items
        .iter()
        .find(|c| c.title == "Console SNES para peças")
        .expect("unknown price item must appear without a ceiling");
    assert!(unknown.price.is_none());
    assert_eq!(unknown.price_kind, PriceKind::Unknown);
    assert_eq!(unknown.condition, Condition::ForParts);

    let req = SearchRequest {
        filters: SearchFilters {
            max_price: Some(brl(25_000)),
            ..Default::default()
        },
        ..request("snes", &["loja-exemplo"])
    };
    let capped = run_search(&h.engine, &ana, req).await;
    assert!(capped
        .items
        .iter()
        .all(|c| c.title != "Console SNES para peças"));
    assert!(
        capped
            .excluded
            .get("excluded_unknown_price")
            .copied()
            .unwrap_or(0)
            >= 1
    );
}

#[tokio::test]
async fn unsupported_location_filter_is_reported_and_never_confirms_geography() {
    // AC-15: a radius filter no source supports is reported and no item is
    // declared geographically confirmed.
    let h = harness().await;
    let ana = principal("ana");
    let req = SearchRequest {
        filters: SearchFilters {
            location: Some(shopper_domain::search::LocationFilter {
                city: Some("Rio de Janeiro".into()),
                radius_km: Some(20),
                ..Default::default()
            }),
            ..Default::default()
        },
        ..request("snes", &["loja-exemplo", "classificados-exemplo"])
    };
    let page = run_search(&h.engine, &ana, req).await;
    assert_eq!(page.status, SearchState::Complete);
    assert!(page.items.is_empty());
    assert!(page.unsupported_filters.contains(&"location".to_string()));
    assert!(
        page.excluded
            .get("excluded_unconfirmed_location")
            .copied()
            .unwrap_or(0)
            >= 1
    );
}

#[tokio::test]
async fn price_order_orders_comparable_prices_and_keeps_unknown_last() {
    let h = harness().await;
    let ana = principal("ana");
    let req = SearchRequest {
        order: SortOrder::PriceAsc,
        ..request("snes", &["loja-exemplo", "classificados-exemplo"])
    };
    let page = run_search(&h.engine, &ana, req).await;
    let amounts: Vec<Option<i64>> = page
        .items
        .iter()
        .map(|c| c.price.as_ref().map(|m| m.minor_units()))
        .collect();
    // Known fixed prices ascending first: 22000, 23000, 24000, 109990, 120000, 249900; unknown last.
    assert_eq!(
        &amounts[..6],
        &[
            Some(22_000),
            Some(23_000),
            Some(24_000),
            Some(109_990),
            Some(120_000),
            Some(249_900)
        ]
    );
    assert_eq!(amounts[6], None);
    assert_eq!(amounts[7], None);
    assert!(page
        .unsupported_filters
        .contains(&"order:price_asc".to_string()));

    let unknown_only =
        run_search(&h.engine, &ana, request("snes", &["classificados-exemplo"])).await;
    let sorted_newest = run_search(
        &h.engine,
        &ana,
        SearchRequest {
            order: SortOrder::Newest,
            ..request("snes", &["classificados-exemplo"])
        },
    )
    .await;
    let _ = (unknown_only, sorted_newest);
}

#[tokio::test]
async fn search_pagination_cursor_is_signed_bound_to_person_and_run() {
    let h = harness().await;
    let ana = principal("ana");
    let rui = principal("rui");
    let run = h
        .engine
        .start_search(&ana, request("snes", &["loja-exemplo"]))
        .await
        .unwrap();
    h.engine
        .wait_for_search(&run.id, Duration::from_secs(5))
        .await
        .unwrap();

    let first = h
        .engine
        .search_page(&ana, &run.id, None, Some(2))
        .await
        .unwrap();
    assert_eq!(first.items.len(), 2);
    assert_eq!(first.total, 5);
    let cursor = first
        .next_cursor
        .clone()
        .expect("more results must carry a cursor");
    let second = h
        .engine
        .search_page(&ana, &run.id, Some(&cursor), Some(10))
        .await
        .unwrap();
    assert_eq!(second.items.len(), 3);
    assert!(second.next_cursor.is_none());
    let mut seen: Vec<String> = first
        .items
        .iter()
        .chain(second.items.iter())
        .map(|c| c.listing_id.to_string())
        .collect();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 5, "ids never repeat across pages of a search");

    // Tampered cursor is refused.
    let err = h
        .engine
        .search_page(&ana, &run.id, Some(&format!("{cursor}x")), Some(10))
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidCursor);
    // Another person's cursor is refused on this run (and the run itself is not theirs).
    let rui_run = h
        .engine
        .start_search(&rui, request("snes", &["loja-exemplo"]))
        .await
        .unwrap();
    h.engine
        .wait_for_search(&rui_run.id, Duration::from_secs(5))
        .await
        .unwrap();
    let err = h
        .engine
        .search_page(&rui, &rui_run.id, Some(&cursor), Some(10))
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidCursor);
    let err = h
        .engine
        .search_page(&rui, &run.id, None, None)
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::NotFound);

    // Expired cursor is refused once the clock moves past its validity.
    h.clock.advance(time::Duration::days(8));
    let err = h
        .engine
        .search_page(&ana, &run.id, Some(&cursor), Some(10))
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidCursor);
}

#[tokio::test]
async fn default_sources_consult_enabled_eligible_ones_only_and_report_failures() {
    let h = harness().await;
    let ana = principal("ana");
    let page = run_search(&h.engine, &ana, request("snes", &[])).await;
    // All fixture sources are enabled; fonte-expirada answers 401 and the
    // API-key fixture needs an account, so the search is partial and says
    // which sources need attention.
    assert_eq!(page.status, SearchState::Partial);
    assert_eq!(page.sources.len(), 4);
    assert!(page
        .sources
        .iter()
        .any(|s| s.source_id.as_str() == "fonte-expirada"
            && s.status == SourceRunState::AuthRequired));
    assert!(page.sources.iter().any(
        |s| s.source_id.as_str() == "loja-api-key" && s.status == SourceRunState::AuthRequired
    ));
    assert!(!page.items.is_empty());

    // An unknown explicit source is a request error, not a silent omission.
    let err = h
        .engine
        .start_search(&ana, request("snes", &["nao-existe"]))
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn disabled_source_stops_future_calls_and_preserves_observations() {
    // AC-30 + AC-25: disabling stops calls; an enabled search keeps observed data.
    let h = harness().await;
    let ana = principal("ana");
    let first = run_search(&h.engine, &ana, request("snes", &["loja-exemplo"])).await;
    let saved_listing = first.items[0].listing_id.clone();

    let admin = principal("operator");
    let view = h
        .engine
        .set_source_enabled(&admin, &source("loja-exemplo"), false)
        .await
        .unwrap();
    assert!(!view.enabled);
    assert!(view.executable_operations.is_empty());

    let page = run_search(&h.engine, &ana, request("snes", &["loja-exemplo"])).await;
    assert_eq!(page.status, SearchState::Failed);
    assert_eq!(page.sources[0].status, SourceRunState::PolicyBlocked);
    assert!(page.items.is_empty());

    // Observations are preserved and still readable.
    let detail = h.engine.get_listing(&ana, &saved_listing).await.unwrap();
    assert_eq!(detail.card.listing_id, saved_listing);

    // A person without admin:sources cannot toggle sources.
    let limited = shopper_domain::auth::Principal {
        person_id: PersonId::parse("rui").unwrap(),
        scopes: vec![shopper_domain::auth::Scope::SourcesRead],
        token_id: None,
    };
    let err = h
        .engine
        .set_source_enabled(&limited, &source("loja-exemplo"), true)
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::Forbidden);

    // Re-enabling restores search.
    h.engine
        .set_source_enabled(&admin, &source("loja-exemplo"), true)
        .await
        .unwrap();
    let page = run_search(&h.engine, &ana, request("snes", &["loja-exemplo"])).await;
    assert_eq!(page.status, SearchState::Complete);
    // The audit log records both admin changes.
    let audit = h.engine.list_audit(&admin, 10).await.unwrap();
    assert!(audit.iter().any(|a| a.operation == "source.disable"));
    assert!(audit.iter().any(|a| a.operation == "source.enable"));
}

// ---------------------------------------------------------------------------
// Listings: resolve, detail, prices, refresh and stale
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resolves_a_supported_url_reads_detail_and_prices() {
    let h = harness().await;
    let ana = principal("ana");
    let detail = h
        .engine
        .resolve_url(&ana, "https://loja-exemplo.example.invalid/item/snes-1")
        .await
        .unwrap();
    assert_eq!(detail.card.native_id, "snes-1");
    assert_eq!(detail.card.title, "SNES Original com caixa e manual");
    assert_eq!(detail.card.price.as_ref().unwrap().minor_units(), 109_990);
    let installments = detail.card.installments.as_ref().unwrap();
    assert_eq!(installments.count, 10);
    assert_eq!(installments.amount.minor_units(), 10_999);
    assert_eq!(
        detail.attributes.get("voltagem").map(String::as_str),
        Some("110V")
    );
    assert_eq!(detail.card.category.as_deref(), Some("Games"));
    assert_eq!(
        detail.card.seller.as_ref().unwrap().name.as_deref(),
        Some("Loja Exemplo")
    );
    assert_eq!(
        detail.card.location.as_ref().unwrap().city.as_deref(),
        Some("Rio de Janeiro")
    );
    assert!(!detail.card.stale);
    // Provenance records extraction method and path for critical fields.
    assert!(detail
        .provenance
        .iter()
        .any(|p| p.field == "price" && p.method == "css"));

    let prices = h
        .engine
        .listing_prices(&ana, &detail.card.listing_id)
        .await
        .unwrap();
    assert_eq!(prices.len(), 1);
    assert_eq!(prices[0].minor_units, 109_990);

    // Hosts outside every source, private addresses and wrong path shapes are refused.
    let err = h
        .engine
        .resolve_url(&ana, "https://evil.invalid/item/1")
        .await
        .unwrap_err();
    assert!(matches!(
        err.code(),
        ErrorCode::NotFound | ErrorCode::PolicyBlocked
    ));
    let err = h
        .engine
        .resolve_url(&ana, "http://127.0.0.1/secret")
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::PolicyBlocked);
    let err = h
        .engine
        .resolve_url(&ana, "https://loja-exemplo.example.invalid/another/path")
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::NotFoundConfirmed);
}

#[tokio::test]
async fn failed_refresh_marks_stale_and_never_marks_sold() {
    // AC-14: network/source failure on an active listing keeps last known data
    // marked stale; availability is not changed to sold or removed.
    let h = harness().await;
    let ana = principal("ana");
    let source_id = source("fonte-expirada");
    let draft = ListingDraft {
        native_id: "x-1".into(),
        title: "Anúncio observado antes da falha".into(),
        url: ValidatedUrl::parse("https://expirada.example.invalid/item/x-1").unwrap(),
        price: Some(brl(15_000)),
        price_kind: PriceKind::Fixed,
        installments: None,
        condition: Condition::Used,
        condition_raw: Some("Usado".into()),
        availability: Availability::Available,
        availability_raw: Some("Disponível".into()),
        description: None,
        image_url: None,
        gallery: Vec::new(),
        previous_price: None,
        shipping: None,
        seller: None,
        location: None,
        category: None,
        published_at: None,
        attributes: Default::default(),
        variant_key: None,
        gtin: None,
        provenance: vec![],
    };
    let recorded = h
        .repo
        .record_listing(
            &source_id,
            "public",
            &draft,
            datetime!(2026-12-27 10:00 UTC),
            "fonte-expirada@0.1.0",
        )
        .await
        .unwrap();
    // Make the observation old enough to pass the refresh spacing rule.
    assert!(recorded.created);

    let err = h
        .engine
        .refresh_listing(&ana, &recorded.listing_id)
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::AuthRequired);
    let detail = h
        .engine
        .get_listing(&ana, &recorded.listing_id)
        .await
        .unwrap();
    assert!(
        detail.card.stale,
        "failed refresh must mark the last observation stale"
    );
    assert_eq!(detail.card.availability, Availability::Available);
    assert_eq!(detail.card.price.as_ref().unwrap().minor_units(), 15_000);
    // Immediate second refresh is rate-limited instead of hammering the origin.
    let err = h
        .engine
        .refresh_listing(&ana, &recorded.listing_id)
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::TooManyRequests);
}

// ---------------------------------------------------------------------------
// Favorites, collections, idempotency, ownership
// ---------------------------------------------------------------------------

#[tokio::test]
async fn favorites_collections_and_idempotent_writes() {
    let h = harness().await;
    let ana = principal("ana");
    let rui = principal("rui");
    let page = run_search(&h.engine, &ana, request("snes", &["loja-exemplo"])).await;
    let listing = page.items[0].listing_id.clone();

    // AC-19: same key + same body replays the original result; a different
    // body under the same key conflicts.
    let body = serde_json::json!({ "listing_id": listing.as_str(), "note": "primeiro" });
    let (status1, first) = h
        .engine
        .idempotent::<shopper_domain::ports::Favorite, _, _>(
            &ana.person_id,
            "add_favorite",
            Some("key-1"),
            &body,
            || async {
                let fav = h
                    .engine
                    .add_favorite(&ana, &listing, Some("primeiro".into()))
                    .await?;
                Ok((201, fav))
            },
        )
        .await
        .unwrap();
    assert_eq!(status1, 201);
    let (status2, replay) = h
        .engine
        .idempotent::<shopper_domain::ports::Favorite, _, _>(
            &ana.person_id,
            "add_favorite",
            Some("key-1"),
            &body,
            || async { unreachable!("replay must not execute the operation again") },
        )
        .await
        .unwrap();
    assert_eq!(status2, 201);
    assert_eq!(first, replay);

    let other_body = serde_json::json!({ "listing_id": listing.as_str(), "note": "outro" });
    let err = h
        .engine
        .idempotent::<shopper_domain::ports::Favorite, _, _>(
            &ana.person_id,
            "add_favorite",
            Some("key-1"),
            &other_body,
            || async { unreachable!() },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::IdempotencyConflict);
    // Same key under another person is independent.
    let (_, rui_fav) = h
        .engine
        .idempotent(
            &rui.person_id,
            "add_favorite",
            Some("key-1"),
            &body,
            || async {
                let fav = h.engine.add_favorite(&rui, &listing, None).await?;
                Ok((201, fav))
            },
        )
        .await
        .unwrap();
    assert_ne!(first, rui_fav);

    // Adding again without a key is idempotent by unique key.
    let again = h.engine.add_favorite(&ana, &listing, None).await.unwrap();
    assert_eq!(
        again.id,
        serde_json::from_value::<shopper_domain::ports::Favorite>(first)
            .unwrap()
            .id
    );
    assert_eq!(h.engine.list_favorites(&ana).await.unwrap().len(), 1);
    assert_eq!(h.engine.list_favorites(&rui).await.unwrap().len(), 1);

    // Collections: private, renamed, items added/removed idempotently.
    let col = h
        .engine
        .create_collection(&ana, "RetroGaming 2027")
        .await
        .unwrap();
    assert!(h.engine.list_collection_cards(&rui, &col.id).await.is_err());
    assert!(h
        .engine
        .add_collection_item(&rui, &col.id, &listing)
        .await
        .is_err());
    assert!(h
        .engine
        .add_collection_item(&ana, &col.id, &listing)
        .await
        .unwrap());
    assert!(!h
        .engine
        .add_collection_item(&ana, &col.id, &listing)
        .await
        .unwrap());
    assert_eq!(
        h.engine
            .list_collection_cards(&ana, &col.id)
            .await
            .unwrap()
            .len(),
        1
    );
    let renamed = h
        .engine
        .rename_collection(&ana, &col.id, "Homelab")
        .await
        .unwrap();
    assert_eq!(renamed.title, "Homelab");
    assert!(!h.engine.delete_collection(&rui, &col.id).await.unwrap());
    assert!(h
        .engine
        .remove_collection_item(&ana, &col.id, &listing)
        .await
        .unwrap());
    assert!(h.engine.delete_collection(&ana, &col.id).await.unwrap());

    // Removing a favorite only affects the caller; it is idempotent.
    assert!(h.engine.remove_favorite(&rui, &listing).await.unwrap());
    assert_eq!(h.engine.list_favorites(&ana).await.unwrap().len(), 1);
    assert!(h.engine.list_favorites(&rui).await.unwrap().is_empty());
    assert!(h.engine.remove_favorite(&ana, &listing).await.unwrap());
    assert!(!h.engine.remove_favorite(&ana, &listing).await.unwrap());
}

#[tokio::test]
async fn objects_of_another_person_are_not_found() {
    // AC-09: person A cannot read B's search, cursor, favorites, watches or
    // collection by guessing identifiers.
    let h = harness().await;
    let ana = principal("ana");
    let rui = principal("rui");
    let page = run_search(&h.engine, &ana, request("snes", &["loja-exemplo"])).await;
    let listing = page.items[0].listing_id.clone();
    let watch = h
        .engine
        .create_watch(
            &ana,
            NewWatch {
                kind: WatchKind::Listing,
                listing_id: Some(listing.clone()),
                query: None,
                rule: WatchRule::PriceBelow {
                    target: brl(500_000),
                    notify_first_below: false,
                    rearm_hysteresis_bps: 0,
                },
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();
    let col = h.engine.create_collection(&ana, "Minha").await.unwrap();
    h.engine.add_favorite(&ana, &listing, None).await.unwrap();

    assert_eq!(
        h.engine
            .search_page(&rui, &page.search_id, None, None)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::NotFound
    );
    assert_eq!(
        h.engine
            .search_status(&rui, &page.search_id)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::NotFound
    );
    assert_eq!(
        h.engine
            .cancel_search(&rui, &page.search_id)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::NotFound
    );
    assert_eq!(
        h.engine
            .get_watch(&rui, &watch.id)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::NotFound
    );
    assert_eq!(
        h.engine
            .run_watch_now(&rui, &watch.id)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::NotFound
    );
    assert!(!h.engine.delete_watch(&rui, &watch.id).await.unwrap());
    assert_eq!(
        h.engine
            .list_collection_cards(&rui, &col.id)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::NotFound
    );
    assert!(h.engine.list_favorites(&rui).await.unwrap().is_empty());
    assert!(h.engine.list_watches(&rui).await.unwrap().is_empty());
    assert!(h
        .engine
        .list_alerts(&rui, false, 10)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        h.engine
            .get_listing(&rui, &listing)
            .await
            .unwrap()
            .card
            .listing_id,
        listing
    );
}

// ---------------------------------------------------------------------------
// History and saved searches
// ---------------------------------------------------------------------------

#[tokio::test]
async fn history_and_saved_searches_are_personal() {
    let h = harness().await;
    let ana = principal("ana");
    let rui = principal("rui");
    run_search(&h.engine, &ana, request("snes", &["loja-exemplo"])).await;
    run_search(&h.engine, &ana, request("mega drive", &["loja-exemplo"])).await;
    let history = h.engine.list_history(&ana, 10).await.unwrap();
    assert_eq!(history.len(), 2);
    assert!(h.engine.list_history(&rui, 10).await.unwrap().is_empty());
    assert!(!h
        .engine
        .delete_history_entry(&rui, &history[0].id)
        .await
        .unwrap());
    assert!(h
        .engine
        .delete_history_entry(&ana, &history[0].id)
        .await
        .unwrap());
    assert_eq!(h.engine.clear_history(&ana).await.unwrap(), 1);

    let saved = h
        .engine
        .create_saved_search(
            &ana,
            "SNES até 250".to_string(),
            SearchRequest {
                filters: SearchFilters {
                    max_price: Some(brl(25_000)),
                    ..Default::default()
                },
                ..request("snes", &["loja-exemplo"])
            },
        )
        .await
        .unwrap();
    let paused = h
        .engine
        .update_saved_search(&ana, &saved.id, None, None, Some(true))
        .await
        .unwrap();
    assert!(paused.paused);
    let err = h
        .engine
        .run_saved_search(&ana, &saved.id)
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::Conflict);
    assert!(h
        .engine
        .update_saved_search(&rui, &saved.id, Some("x".into()), None, None)
        .await
        .is_err());
    h.engine
        .update_saved_search(&ana, &saved.id, None, None, Some(false))
        .await
        .unwrap();
    let rerun = h.engine.run_saved_search(&ana, &saved.id).await.unwrap();
    let state = h
        .engine
        .wait_for_search(&rerun.id, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(state, SearchState::Complete);
    assert!(h.engine.delete_saved_search(&ana, &saved.id).await.unwrap());
    assert!(!h.engine.delete_saved_search(&rui, &saved.id).await.unwrap());
}

// ---------------------------------------------------------------------------
// Authentication and tokens
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tokens_have_scopes_and_revocation() {
    let h = harness_at(
        repo_fixtures(),
        datetime!(2026-12-27 15:00 UTC),
        Some("admin-secret-token-value-0001"),
    )
    .await;
    // Admin bootstrap token.
    let admin = h
        .engine
        .authenticate("admin-secret-token-value-0001")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(admin.person_id.as_str(), "operator");
    assert!(admin.has(shopper_domain::auth::Scope::AdminSources));
    assert!(h.engine.authenticate("wrong").await.unwrap().is_none());

    // Personal token shown once; only its hash is stored.
    let (record, plaintext) = h
        .engine
        .create_token(
            PersonId::parse("rui").unwrap(),
            "cli".into(),
            vec![
                shopper_domain::auth::Scope::ListingsRead,
                shopper_domain::auth::Scope::FavoritesWrite,
            ],
        )
        .await
        .unwrap();
    assert!(plaintext.starts_with("psh_"));
    assert_eq!(plaintext.len(), 68);
    assert!(!serde_json::to_string(&record).unwrap().contains(&plaintext));
    let principal = h.engine.authenticate(&plaintext).await.unwrap().unwrap();
    assert_eq!(principal.person_id.as_str(), "rui");
    assert!(principal.has(shopper_domain::auth::Scope::FavoritesWrite));
    assert!(!principal.has(shopper_domain::auth::Scope::WatchesWrite));
    assert_eq!(
        h.engine
            .list_tokens(&PersonId::parse("rui").unwrap())
            .await
            .unwrap()
            .len(),
        1
    );

    assert!(h
        .engine
        .revoke_token(&PersonId::parse("rui").unwrap(), &record.id)
        .await
        .unwrap());
    assert!(h.engine.authenticate(&plaintext).await.unwrap().is_none());
    assert!(!h
        .engine
        .revoke_token(&PersonId::parse("rui").unwrap(), &record.id)
        .await
        .unwrap());
}

// ---------------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------------

#[tokio::test]
async fn accounts_report_unsupported_flows_and_revoke_owned_records() {
    let h = harness().await;
    let ana = principal("ana");
    // A source without auth methods needs no account.
    let err = h
        .engine
        .connect_account(
            &ana,
            shopper_engine::accounts::ConnectAccountInput {
                source_id: source("loja-exemplo"),
                api_key: "chave-exemplo-1234".into(),
                label: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidRequest);
    // Unknown source.
    let err = h
        .engine
        .connect_account(
            &ana,
            shopper_engine::accounts::ConnectAccountInput {
                source_id: source("nao-existe"),
                api_key: "chave-exemplo-1234".into(),
                label: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::NotFound);

    let account = shopper_domain::accounts::SourceAccount {
        id: shopper_domain::AccountId::parse("acc_01j0000000000000000000000a").unwrap(),
        person_id: ana.person_id.clone(),
        source_id: source("loja-exemplo"),
        account_id: "conta-1".into(),
        identity_hint: Some("a***@example.invalid".into()),
        state: shopper_domain::accounts::AccountState::Active,
        last_validated_at: Some(datetime!(2026-12-27 12:00 UTC)),
        created_at: datetime!(2026-12-27 12:00 UTC),
        updated_at: datetime!(2026-12-27 12:00 UTC),
    };
    h.repo.create_account(&account).await.unwrap();
    assert_eq!(h.engine.list_accounts(&ana).await.unwrap().len(), 1);
    let rui = principal("rui");
    assert!(
        h.engine
            .revoke_account(&rui, &account.id)
            .await
            .unwrap_err()
            .code()
            == ErrorCode::NotFound
    );
    h.engine.revoke_account(&ana, &account.id).await.unwrap();
    let accounts = h.engine.list_accounts(&ana).await.unwrap();
    assert_eq!(
        accounts[0].state,
        shopper_domain::accounts::AccountState::Revoked
    );
    // Export contains the personal data without any secret.
    let export = h.engine.export_person(&ana).await.unwrap();
    assert!(export.get("accounts").is_some());
    assert!(!export.to_string().contains("psh_"));
}

// ---------------------------------------------------------------------------
// Cancellation and deadlines (custom slow source)
// ---------------------------------------------------------------------------

struct SlowAdapter {
    descriptor: SourceDescriptor,
}

#[async_trait]
impl SourceAdapter for SlowAdapter {
    fn descriptor(&self) -> &SourceDescriptor {
        &self.descriptor
    }

    async fn search(
        &self,
        _ctx: &ReadContext,
        _query: &SourceQuery,
    ) -> Result<SourcePage, SourceError> {
        tokio::time::sleep(Duration::from_secs(30)).await;
        Err(SourceError::new(
            ErrorCode::UpstreamTimeout,
            "slow source finished late",
        ))
    }

    async fn get_listing(
        &self,
        _ctx: &ReadContext,
        _native_id: &str,
    ) -> Result<ListingDraft, SourceError> {
        Err(SourceError::new(
            ErrorCode::UnsupportedOperation,
            "not supported",
        ))
    }

    async fn resolve_url(
        &self,
        _ctx: &ReadContext,
        _url: &ValidatedUrl,
    ) -> Result<ResolvedNativeKey, SourceError> {
        Err(SourceError::new(
            ErrorCode::UnsupportedOperation,
            "not supported",
        ))
    }

    async fn probe(&self, _ctx: &ReadContext) -> Result<SourceHealth, SourceError> {
        Err(SourceError::new(
            ErrorCode::UnsupportedOperation,
            "not supported",
        ))
    }
}

struct WithSlowSource {
    inner: Registry,
    slow: Arc<SlowAdapter>,
}

impl SourceRegistry for WithSlowSource {
    fn descriptors(&self) -> Vec<SourceDescriptor> {
        let mut all = self.inner.descriptors();
        all.push(self.slow.descriptor.clone());
        all
    }
    fn descriptor(&self, id: &SourceId) -> Option<SourceDescriptor> {
        if id.as_str() == "fonte-lenta" {
            Some(self.slow.descriptor.clone())
        } else {
            self.inner.descriptor(id)
        }
    }
    fn adapter(&self, id: &SourceId) -> Option<Arc<dyn SourceAdapter>> {
        if id.as_str() == "fonte-lenta" {
            Some(self.slow.clone())
        } else {
            self.inner.adapter(id)
        }
    }
    fn is_fixture(&self, id: &SourceId) -> bool {
        id.as_str() != "fonte-lenta" && self.inner.is_fixture(id)
    }
}

#[tokio::test]
async fn cancel_frees_slots_and_leaves_no_running_state() {
    // AC-29: cancelling a search with a slow source frees the slots and leaves
    // no pending/running status behind; the service keeps working.
    let h = harness().await;
    let slow_descriptor = SourceDescriptor {
        tags: Vec::new(),
        id: source("fonte-lenta"),
        name: "Fonte Lenta".into(),
        version: "0.1.0".into(),
        kind: SourceKind::Specialized,
        domains: vec!["lenta.example.invalid".into()],
        policy: SourcePolicy {
            access_basis: AccessBasis::PublicHtml,
            enabled: true,
            max_concurrent: 1,
            min_interval_ms: 0,
            cache_ttl_seconds: 300,
            detail_cache_ttl_seconds: 300,
            request_timeout_ms: 30000,
            max_body_bytes: 100_000,
        },
        operations: vec![OperationSpec {
            operation: OperationName::Search,
            auth: AuthKind::None,
            filters: vec![],
            orders: vec![],
            currencies: vec![Currency::parse("BRL").unwrap()],
            pagination: false,
            max_pages: 1,
        }],
    };
    let registry = WithSlowSource {
        inner: common::build_registry(&repo_fixtures()),
        slow: Arc::new(SlowAdapter {
            descriptor: slow_descriptor,
        }),
    };
    let engine = Engine::new(
        h.repo.clone(),
        Arc::new(registry),
        h.clock.clone(),
        EngineConfig::default(),
    )
    .await
    .unwrap();
    let ana = principal("ana");
    let run = engine
        .start_search(&ana, request("snes", &["fonte-lenta", "loja-exemplo"]))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    let state = engine.cancel_search(&ana, &run.id).await.unwrap();
    assert_eq!(state, SearchState::Cancelled);
    let waited = engine
        .wait_for_search(&run.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert_eq!(waited, SearchState::Cancelled);
    let status = engine.search_status(&ana, &run.id).await.unwrap();
    assert_eq!(status.status, SearchState::Cancelled);
    assert!(!status
        .sources
        .iter()
        .any(|s| matches!(s.status, SourceRunState::Pending | SourceRunState::Running)));
    assert!(status
        .sources
        .iter()
        .any(|s| s.source_id.as_str() == "fonte-lenta" && s.status == SourceRunState::Cancelled));

    // The engine still serves new searches on the fast source.
    let page = run_search(&engine, &ana, request("snes", &["loja-exemplo"])).await;
    assert_eq!(page.status, SearchState::Complete);
    let _ = HealthState::Unknown;
    let _: Option<ListingCard> = None;
}

// ---------------------------------------------------------------------------
// Storefront
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_page_and_its_refresh_are_one_search_and_each_person_has_their_own() {
    let h = harness().await;
    let (ana, bia) = (principal("ana"), principal("bia"));
    let first = h.engine.open_search(&ana, "snes").await.unwrap();
    let again = h.engine.open_search(&ana, "  SNES ").await.unwrap();
    assert_eq!(first.id, again.id);
    assert_eq!(h.engine.list_history(&ana, 10).await.unwrap().len(), 1);

    let theirs = h.engine.open_search(&bia, "snes").await.unwrap();
    assert_ne!(first.id, theirs.id);
    assert!(h.engine.search_run(&bia, &first.id).await.is_err());

    let renewed = h
        .engine
        .renew_search(&ana, "snes", Asker::Person)
        .await
        .unwrap();
    assert_ne!(first.id, renewed.id);
}

#[tokio::test]
async fn results_are_narrowed_and_counted_without_asking_the_stores_again() {
    use shopper_domain::facets::{Facet, Refinement};
    let h = harness().await;
    let (ana, bia) = (principal("ana"), principal("bia"));
    let run = h.engine.open_search(&ana, "snes").await.unwrap();
    h.engine
        .wait_for_search(&run.id, std::time::Duration::from_secs(10))
        .await
        .unwrap();
    let all = h
        .engine
        .results(&ana, &run, &Refinement::default(), SortOrder::Relevance, 1)
        .await
        .unwrap();
    assert!(all.total > 3);
    assert_eq!(all.total, all.collected);
    let conditions = all
        .groups
        .iter()
        .find(|group| group.facet == Facet::Condition)
        .unwrap();
    let used = conditions
        .choices
        .iter()
        .find(|choice| choice.value == "used")
        .unwrap()
        .count as usize;

    let mut chosen = Refinement::default();
    chosen.toggle(Facet::Condition, "used");
    chosen.max_price = Some(brl(100_000_000));
    let narrowed = h
        .engine
        .results(&ana, &run, &chosen, SortOrder::PriceAsc, 99)
        .await
        .unwrap();
    // The count of a choice is what choosing it leaves, but for the listings
    // without a price, which the range names instead of taking for zero.
    assert_eq!(narrowed.total + narrowed.without_price, used);
    assert_eq!(narrowed.page, narrowed.pages);
    assert_eq!(h.engine.list_history(&ana, 10).await.unwrap().len(), 1);
    assert_eq!(h.engine.past_searches(&ana, 5).await.unwrap().len(), 1);
    assert!(h.engine.past_searches(&bia, 5).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_slow_store_never_holds_the_others_and_two_searches_share_the_places() {
    let h = harness().await;
    let slow = SourceDescriptor {
        id: source("fonte-lenta"),
        name: "Fonte Lenta".into(),
        ..h.engine
            .registry()
            .descriptor(&source("loja-exemplo"))
            .unwrap()
    };
    let engine = Engine::new(
        h.repo.clone(),
        Arc::new(WithSlowSource {
            inner: common::build_registry(&repo_fixtures()),
            slow: Arc::new(SlowAdapter { descriptor: slow }),
        }),
        h.clock.clone(),
        EngineConfig {
            search_source_concurrency: 2,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let ana = principal("ana");
    let wanted = request(
        "snes",
        &["fonte-lenta", "loja-exemplo", "classificados-exemplo"],
    );
    let run = engine.start_search(&ana, wanted.clone()).await.unwrap();
    let ended =
        |state: SourceRunState| !matches!(state, SourceRunState::Pending | SourceRunState::Running);
    let mut answered = 0;
    for _ in 0..200 {
        let status = engine.search_status(&ana, &run.id).await.unwrap();
        answered = status.sources.iter().filter(|s| ended(s.status)).count();
        if answered == 2 {
            assert!(!status.status.is_terminal());
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(answered, 2, "the other stores wait for the slow one");
    // What they answered is there to be shown already.
    let page = engine.search_page(&ana, &run.id, None, None).await.unwrap();
    assert!(page.total > 0);

    // A second search with the slow store takes the last place: a third one
    // waits for its turn instead of asking more stores at once.
    let other = principal("bia");
    let slow_only = request("snes", &["fonte-lenta"]);
    let second = engine.start_search(&other, slow_only).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let third = engine
        .start_search(&other, request("mega drive", &["loja-exemplo"]))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let waiting = engine.search_status(&other, &third.id).await.unwrap();
    assert_eq!(waiting.sources[0].status, SourceRunState::Pending);
    engine.cancel_search(&other, &second.id).await.unwrap();
    let state = engine
        .wait_for_search(&third.id, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(state, SearchState::Complete);
    engine.cancel_search(&ana, &run.id).await.unwrap();
}

#[tokio::test]
async fn a_store_that_comes_off_can_be_turned_on_and_one_that_only_searches_is_not_watched() {
    use shopper_domain::watch::{NewWatch, WatchKind, WatchRule};
    let (_dir, root) = common::temp_fixtures();
    // The same shop, once off from the start and once without a page to read.
    let path = root.join("sources/loja-exemplo.yaml");
    let shop = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, shop.replace("enabled: true", "enabled: false")).unwrap();
    let h = common::harness_at(root.clone(), datetime!(2026-12-27 15:00 UTC), None).await;
    let ana = principal("ana");
    let id = source("loja-exemplo");
    let off = run_search(&h.engine, &ana, request("snes", &["loja-exemplo"])).await;
    assert_eq!(off.sources[0].status, SourceRunState::PolicyBlocked);
    h.engine.set_source_enabled(&ana, &id, true).await.unwrap();
    let on = run_search(&h.engine, &ana, request("snes", &["loja-exemplo"])).await;
    assert_eq!(on.sources[0].status, SourceRunState::Ok);
    let listing = on.items[0].listing_id.clone();
    let watch = |listing_id| NewWatch {
        kind: WatchKind::Listing,
        listing_id: Some(listing_id),
        query: None,
        rule: WatchRule::PriceBelow {
            target: brl(100),
            rearm_hysteresis_bps: 0,
            notify_first_below: true,
        },
        interval_seconds: None,
    };
    let kept = h.engine.create_watch(&ana, watch(listing.clone())).await;
    let kept = kept.unwrap();
    h.engine.run_watch_now(&ana, &kept.id).await.unwrap();

    let only_search = &shop[..shop.find("  get_listing:").unwrap()];
    std::fs::write(&path, only_search).unwrap();
    let engine = common::restart_with_fixtures(&h, root).await;
    let refused = engine.create_watch(&ana, watch(listing)).await.unwrap_err();
    assert_eq!(refused.code(), ErrorCode::UnsupportedOperation);
}

#[tokio::test]
async fn the_token_of_an_agent_ends_by_itself_and_never_holds_what_is_the_persons() {
    use shopper_domain::auth::Scope;
    let h = harness().await;
    let ana = PersonId::parse("ana").unwrap();
    for scope in [Scope::AdminSources, Scope::AccountsManage] {
        let refused = h
            .engine
            .create_agent_token(ana.clone(), "x".into(), vec![scope])
            .await;
        assert_eq!(refused.unwrap_err().code(), ErrorCode::InvalidRequest);
    }
    // Who asks for an action is always a named agent.
    let refused = h
        .engine
        .create_token(ana.clone(), "x".into(), vec![Scope::BuyRequest])
        .await;
    assert_eq!(refused.unwrap_err().code(), ErrorCode::InvalidRequest);

    let (_, token) = h
        .engine
        .create_agent_token(ana, "assistente".into(), vec![Scope::BuyRequest])
        .await
        .unwrap();
    h.clock.advance(time::Duration::days(89));
    assert!(h.engine.authenticate(&token).await.unwrap().is_some());
    assert!(h
        .engine
        .authenticate_session(&token)
        .await
        .unwrap()
        .is_none());
    h.clock.advance(time::Duration::days(1));
    assert!(h.engine.authenticate(&token).await.unwrap().is_none());
}

// ---------------------------------------------------------------------------
// Idempotency under calls at the same moment and calls cut in the middle
// ---------------------------------------------------------------------------

#[tokio::test]
async fn equal_calls_at_the_same_moment_run_once() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let h = harness().await;
    let ana = principal("ana");
    let body = serde_json::json!({ "what": "same" });
    let runs = AtomicU32::new(0);
    let call = || {
        h.engine
            .idempotent::<u32, _, _>(&ana.person_id, "op", Some("k"), &body, || async {
                tokio::time::sleep(Duration::from_millis(60)).await;
                Ok((201, runs.fetch_add(1, Ordering::SeqCst)))
            })
    };
    let answers = tokio::join!(call(), call(), call(), call());
    for answer in [answers.0, answers.1, answers.2, answers.3] {
        assert_eq!(answer.unwrap(), (201, serde_json::json!(0)));
    }
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_call_cut_in_the_middle_is_not_run_again_and_one_that_failed_is() {
    let h = harness().await;
    let ana = principal("ana");
    let body = serde_json::json!({ "what": "same" });
    let slow =
        h.engine
            .idempotent::<u32, _, _>(&ana.person_id, "op", Some("cut"), &body, || async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok((201, 1))
            });
    assert!(tokio::time::timeout(Duration::from_millis(80), slow)
        .await
        .is_err());
    let again = h
        .engine
        .idempotent::<u32, _, _>(&ana.person_id, "op", Some("cut"), &body, || async {
            unreachable!("whether it ran is not known")
        })
        .await
        .unwrap_err();
    assert_eq!(again.code(), ErrorCode::Conflict);
    assert!(again.message().contains("not known"));

    let failed = h
        .engine
        .idempotent::<u32, _, _>(&ana.person_id, "op", Some("fails"), &body, || async {
            Err(shopper_engine::EngineError::coded(
                ErrorCode::NotFound,
                "nothing here",
            ))
        })
        .await;
    assert_eq!(failed.unwrap_err().code(), ErrorCode::NotFound);
    let (status, _) = h
        .engine
        .idempotent::<u32, _, _>(&ana.person_id, "op", Some("fails"), &body, || async {
            Ok((200, 7))
        })
        .await
        .unwrap();
    assert_eq!(status, 200);
}
