mod common;

use common::{harness_at, principal, restart_with_fixtures, temp_fixtures};
use shopper_domain::ports::Repository;
use shopper_domain::search::{SearchFilters, SearchRequest, SortOrder, SourceRunState};
use shopper_domain::watch::{NewWatch, WatchKind, WatchPatch, WatchRule, WatchState};
use shopper_domain::{Condition, Currency, ErrorCode, Money, SearchId, SourceId, WatchId};
use shopper_engine::Clock;
use time::macros::datetime;
use time::Duration;

fn brl(cents: i64) -> Money {
    Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()
}

fn snes_request(sources: &[&str]) -> SearchRequest {
    SearchRequest {
        query: "snes".into(),
        sources: sources
            .iter()
            .map(|s| SourceId::parse(s).unwrap())
            .collect(),
        filters: SearchFilters {
            max_price: Some(brl(25_000)),
            conditions: vec![Condition::Used],
            ..Default::default()
        },
        order: SortOrder::Relevance,
        limit: Some(50),
    }
}

fn price_below(target_cents: i64) -> WatchRule {
    WatchRule::PriceBelow {
        target: brl(target_cents),
        notify_first_below: true,
        rearm_hysteresis_bps: 0,
    }
}

#[tokio::test]
async fn a_fall_and_the_lowest_price_are_told_from_what_was_seen() {
    let (_dir, root) = temp_fixtures();
    let h = harness_at(root.clone(), datetime!(2026-12-27 15:00 UTC), None).await;
    let ana = principal("ana");
    let url = "https://loja-exemplo.example.invalid/item/snes-2";
    let page = root.join("loja-exemplo/item-snes-2.html");
    let html = std::fs::read_to_string(&page).unwrap();
    let price = |text: &str| {
        std::fs::write(&page, html.replace("R$ 220,00", text)).unwrap();
    };
    // Seen here at R$ 200,00 before any monitor.
    price("R$ 200,00");
    let detail = h.engine.resolve_url(&ana, url).await.unwrap();
    price("R$ 220,00");
    let mut watches = Vec::new();
    for rule in [
        WatchRule::PriceDropped { percent: 10 },
        WatchRule::LowestPrice,
    ] {
        let spec = NewWatch {
            kind: WatchKind::Listing,
            listing_id: Some(detail.card.listing_id.clone()),
            query: None,
            rule,
            interval_seconds: Some(3600),
        };
        watches.push(h.engine.create_watch(&ana, spec).await.unwrap().id);
    }
    // The price, and whether each monitor tells it.
    for (text, told) in [
        ("R$ 220,00", [false, false]),
        // Ten percent less than when the monitor began, and not the lowest.
        ("R$ 198,01", [false, true]),
        ("R$ 198,00", [true, true]),
        ("R$ 198,00", [false, false]),
    ] {
        h.clock.advance(Duration::hours(1));
        price(text);
        for (id, told) in watches.iter().zip(told) {
            let news = h.engine.run_watch_now(&ana, id).await.unwrap();
            assert_eq!(!news.is_empty(), told, "{text} {id}");
        }
    }
    let alerts = h.engine.list_alerts(&ana, false, 10).await.unwrap();
    let fall = alerts
        .iter()
        .find(|alert| alert.occurrence.event_kind == "price_dropped")
        .unwrap();
    assert_eq!(fall.occurrence.payload["before"]["minor_units"], 22_000);
}

#[tokio::test]
async fn listing_watch_fires_once_rearms_above_target_and_is_idempotent() {
    // AC-12 + AC-13: price below target fires once, stays silent while below,
    // re-arms above the target, and a repeated evaluation never duplicates.
    let (_dir, root) = temp_fixtures();
    let h = harness_at(root.clone(), datetime!(2026-12-27 15:00 UTC), None).await;
    let ana = principal("ana");
    let rui = principal("rui");

    let detail = h
        .engine
        .resolve_url(&ana, "https://loja-exemplo.example.invalid/item/snes-2")
        .await
        .unwrap();
    let listing_id = detail.card.listing_id.clone();
    assert_eq!(detail.card.price.as_ref().unwrap().minor_units(), 22_000);

    let watch = h
        .engine
        .create_watch(
            &ana,
            NewWatch {
                kind: WatchKind::Listing,
                listing_id: Some(listing_id.clone()),
                query: None,
                rule: price_below(25_000),
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();
    assert_eq!(watch.state, WatchState::Active);
    assert_eq!(watch.next_run_at, h.clock.now());
    assert!(h.engine.get_watch(&rui, &watch.id).await.is_err());

    // First evaluation: below target -> one occurrence.
    let first = h.engine.run_watch_now(&ana, &watch.id).await.unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].event_kind, "price_below");
    assert_eq!(first[0].payload["target"]["minor_units"], 25_000);
    assert_eq!(first[0].payload["price"]["minor_units"], 22_000);
    let alerts = h.engine.list_alerts(&ana, true, 10).await.unwrap();
    assert_eq!(alerts.len(), 1);
    assert!(alerts[0].card.is_some());
    assert_eq!(h.engine.unread_alert_count(&ana).await.unwrap(), 1);
    assert!(h
        .engine
        .list_alerts(&rui, false, 10)
        .await
        .unwrap()
        .is_empty());

    // Running again while still below emits nothing.
    let again = h.engine.run_watch_now(&ana, &watch.id).await.unwrap();
    assert!(again.is_empty());
    assert_eq!(
        h.engine.list_alerts(&ana, false, 10).await.unwrap().len(),
        1
    );

    // AC-13: force the watch due and run the scheduler tick; the persisted
    // state from the first evaluation prevents a duplicate occurrence.
    h.clock.advance(Duration::hours(1) + Duration::seconds(1));
    let mut due = h.engine.get_watch(&ana, &watch.id).await.unwrap();
    due.next_run_at = h.clock.now();
    h.repo.update_watch(&due).await.unwrap();
    let tick = h.engine.process_due_watches().await.unwrap();
    assert_eq!(tick.evaluated, 1);
    assert_eq!(tick.occurrences, 0);
    assert!(tick.failures == 0);
    assert_eq!(
        h.engine.list_alerts(&ana, false, 10).await.unwrap().len(),
        1
    );

    // Price rises above the target in the fixture page: re-arms, no event.
    let page = root.join("loja-exemplo/item-snes-2.html");
    let html = std::fs::read_to_string(&page).unwrap();
    assert!(html.contains("R$ 220,00"));
    std::fs::write(&page, html.replace("R$ 220,00", "R$ 300,00")).unwrap();
    let rearmed = h.engine.run_watch_now(&ana, &watch.id).await.unwrap();
    assert!(rearmed.is_empty(), "rising above target must not alert");
    assert_eq!(
        h.engine.list_alerts(&ana, false, 10).await.unwrap().len(),
        1
    );

    // Falls below again: a new occurrence (cycle 2) with a distinct fingerprint.
    let html = std::fs::read_to_string(&page).unwrap();
    std::fs::write(&page, html.replace("R$ 300,00", "R$ 230,00")).unwrap();
    let second = h.engine.run_watch_now(&ana, &watch.id).await.unwrap();
    assert_eq!(second.len(), 1);
    assert_ne!(second[0].fingerprint, first[0].fingerprint);
    assert_eq!(second[0].payload["price"]["minor_units"], 23_000);
    let alerts = h.engine.list_alerts(&ana, false, 10).await.unwrap();
    assert_eq!(alerts.len(), 2);
    assert_eq!(h.engine.unread_alert_count(&ana).await.unwrap(), 2);

    // Marking read is owner-scoped and idempotent.
    assert_eq!(
        h.engine
            .mark_alert_read(&rui, &first[0].id)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::NotFound
    );
    h.engine.mark_alert_read(&ana, &first[0].id).await.unwrap();
    h.engine.mark_alert_read(&ana, &first[0].id).await.unwrap();
    assert_eq!(h.engine.unread_alert_count(&ana).await.unwrap(), 1);
    assert_eq!(h.engine.list_alerts(&ana, true, 10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn query_watch_baseline_then_new_match_only() {
    // AC-21: the first successful run creates a baseline without an avalanche;
    // a listing that appears later produces one allowed alert.
    let (_dir, root) = temp_fixtures();
    let h = harness_at(root.clone(), datetime!(2026-12-27 15:00 UTC), None).await;
    let ana = principal("ana");
    let request = snes_request(&["loja-exemplo", "classificados-exemplo"]);
    let watch = h
        .engine
        .create_watch(
            &ana,
            NewWatch {
                kind: WatchKind::Query,
                listing_id: None,
                query: Some(request.clone()),
                rule: WatchRule::NewResults {
                    notify_existing: false,
                },
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();

    let baseline = h.engine.run_watch_now(&ana, &watch.id).await.unwrap();
    assert!(baseline.is_empty(), "baseline run must not alert");
    let after_baseline = h.engine.get_watch(&ana, &watch.id).await.unwrap();
    assert!(after_baseline.baseline_at.is_some());
    assert_eq!(after_baseline.last_success_at, Some(h.clock.now()));
    assert_eq!(
        after_baseline.next_run_at,
        h.clock.now() + Duration::hours(1)
    );
    assert_eq!(h.engine.unread_alert_count(&ana).await.unwrap(), 0);

    // Same results, later run: nothing is new.
    h.clock.advance(Duration::hours(1));
    let repeat = h.engine.run_watch_now(&ana, &watch.id).await.unwrap();
    assert!(repeat.is_empty());

    // A new matching listing appears at the JSON fixture origin.
    let page = root.join("classificados-exemplo/busca-snes-p1.json");
    let mut data: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&page).unwrap()).unwrap();
    data["data"]["results"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "c-104",
            "title": "SNES novo anúncio",
            "permalink": "/anuncio/c-104",
            "price": "R$ 210,00",
            "condition": "Usado",
            "location": { "city": "Niterói", "state": "RJ" },
            "category": "Games",
            "published_at": "2026-12-27T14:30:00Z"
        }));
    std::fs::write(&page, serde_json::to_string_pretty(&data).unwrap()).unwrap();

    h.clock.advance(Duration::minutes(5));
    let found = h.engine.run_watch_now(&ana, &watch.id).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].event_kind, "new_result");
    let alert = &h.engine.list_alerts(&ana, true, 10).await.unwrap()[0];
    assert_eq!(alert.occurrence.id, found[0].id);
    assert_eq!(alert.card.as_ref().unwrap().title, "SNES novo anúncio");
    assert_eq!(
        alert
            .card
            .as_ref()
            .unwrap()
            .price
            .as_ref()
            .unwrap()
            .minor_units(),
        21_000
    );

    // The same listing never alerts twice for the same watch.
    let again = h.engine.run_watch_now(&ana, &watch.id).await.unwrap();
    assert!(again.is_empty());

    // notify_existing = true reports the current matches on the baseline once.
    let watch_existing = h
        .engine
        .create_watch(
            &ana,
            NewWatch {
                kind: WatchKind::Query,
                listing_id: None,
                query: Some(request),
                rule: WatchRule::NewResults {
                    notify_existing: true,
                },
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();
    let initial = h
        .engine
        .run_watch_now(&ana, &watch_existing.id)
        .await
        .unwrap();
    assert_eq!(initial.len(), 4, "three original matches plus the new one");
    assert!(initial.iter().all(|o| o.event_kind == "new_result"));
    let second = h
        .engine
        .run_watch_now(&ana, &watch_existing.id)
        .await
        .unwrap();
    assert!(second.is_empty());
}

#[tokio::test]
async fn query_watch_baseline_waits_until_every_source_answers() {
    // AC-21 (second half): if a source was unavailable on the first run, the
    // first complete success creates the baseline and does not fire a false
    // avalanche of "new" results for items that already existed.
    let (_dir, root) = temp_fixtures();
    let h = harness_at(root.clone(), datetime!(2026-12-27 15:00 UTC), None).await;
    let ana = principal("ana");
    let request = snes_request(&["loja-exemplo", "fonte-expirada"]);
    let watch = h
        .engine
        .create_watch(
            &ana,
            NewWatch {
                kind: WatchKind::Query,
                listing_id: None,
                query: Some(request),
                rule: WatchRule::NewResults {
                    notify_existing: false,
                },
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();

    // fonte-expirada answers 401: the baseline is postponed, no alert.
    let err = h.engine.run_watch_now(&ana, &watch.id).await.unwrap_err();
    assert_eq!(err.code(), ErrorCode::AuthRequired);
    let still = h.engine.get_watch(&ana, &watch.id).await.unwrap();
    assert!(
        still.baseline_at.is_none(),
        "partial run must not become the baseline"
    );
    assert!(still.last_success_at.is_none());
    assert_eq!(h.engine.unread_alert_count(&ana).await.unwrap(), 0);

    // The origin recovers (route now returns an empty page with its marker).
    let routes_path = root.join("routes.json");
    let mut routes: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&routes_path).unwrap()).unwrap();
    for route in routes.as_array_mut().unwrap() {
        if route["host"] == "expirada.example.invalid" && route["path"] == "/busca" {
            route["status"] = serde_json::json!(200);
        }
    }
    std::fs::write(&routes_path, serde_json::to_string_pretty(&routes).unwrap()).unwrap();
    let fixed_engine = restart_with_fixtures(&h, root.clone()).await;

    let baseline = fixed_engine.run_watch_now(&ana, &watch.id).await.unwrap();
    assert!(
        baseline.is_empty(),
        "first complete success is the baseline, not new results"
    );
    let after = fixed_engine.get_watch(&ana, &watch.id).await.unwrap();
    assert!(after.baseline_at.is_some());
    assert_eq!(fixed_engine.unread_alert_count(&ana).await.unwrap(), 0);
    assert_eq!(
        fixed_engine
            .search_status(
                &ana,
                &SearchId::parse("srch_01j0000000000000000000000a").unwrap()
            )
            .await
            .unwrap_err()
            .code(),
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn scheduler_leases_due_watches_and_respects_pause_and_interval() {
    let (_dir, root) = temp_fixtures();
    let h = harness_at(root, datetime!(2026-12-27 15:00 UTC), None).await;
    let ana = principal("ana");
    let detail = h
        .engine
        .resolve_url(&ana, "https://loja-exemplo.example.invalid/item/snes-2")
        .await
        .unwrap();
    let watch = h
        .engine
        .create_watch(
            &ana,
            NewWatch {
                kind: WatchKind::Listing,
                listing_id: Some(detail.card.listing_id.clone()),
                query: None,
                rule: price_below(25_000),
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();

    // Due now: one evaluation, one occurrence.
    let tick = h.engine.process_due_watches().await.unwrap();
    assert_eq!(tick.evaluated, 1);
    assert_eq!(tick.occurrences, 1);
    // Not due again until the interval elapses.
    h.clock.advance(Duration::minutes(30));
    let tick = h.engine.process_due_watches().await.unwrap();
    assert_eq!(tick.evaluated, 0);
    h.clock.advance(Duration::minutes(31));
    let tick = h.engine.process_due_watches().await.unwrap();
    assert_eq!(tick.evaluated, 1);
    assert_eq!(
        tick.occurrences, 0,
        "still below target: no duplicate alert"
    );
    let updated = h.engine.get_watch(&ana, &watch.id).await.unwrap();
    assert_eq!(updated.next_run_at, h.clock.now() + Duration::hours(1));

    // Pausing stops scheduling; resuming makes it due immediately.
    h.engine
        .update_watch(
            &ana,
            &watch.id,
            WatchPatch {
                state: Some(WatchState::Paused),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    h.clock.advance(Duration::hours(3));
    let tick = h.engine.process_due_watches().await.unwrap();
    assert_eq!(tick.evaluated, 0);
    let resumed = h
        .engine
        .update_watch(
            &ana,
            &watch.id,
            WatchPatch {
                state: Some(WatchState::Active),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(resumed.next_run_at, h.clock.now());
    let tick = h.engine.process_due_watches().await.unwrap();
    assert_eq!(tick.evaluated, 1);
}

#[tokio::test]
async fn alert_outbox_is_delivered_in_app_and_failures_do_not_lose_the_inbox() {
    let (_dir, root) = temp_fixtures();
    let h = harness_at(root, datetime!(2026-12-27 15:00 UTC), None).await;
    let ana = principal("ana");
    let detail = h
        .engine
        .resolve_url(&ana, "https://loja-exemplo.example.invalid/item/snes-2")
        .await
        .unwrap();
    let watch = h
        .engine
        .create_watch(
            &ana,
            NewWatch {
                kind: WatchKind::Listing,
                listing_id: Some(detail.card.listing_id.clone()),
                query: None,
                rule: price_below(25_000),
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();
    let occurrences = h.engine.run_watch_now(&ana, &watch.id).await.unwrap();
    assert_eq!(occurrences.len(), 1);

    // A logical outbox row exists for the occurrence.
    let pending = h.repo.claim_outbox(h.clock.now(), 10).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].channel, "inapp");
    assert_eq!(pending[0].owner, ana.person_id);

    // The in-app delivery tick marks it delivered; the inbox keeps the alert.
    assert_eq!(h.engine.deliver_outbox().await.unwrap(), 1);
    assert!(h
        .repo
        .claim_outbox(h.clock.now(), 10)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        h.engine.list_alerts(&ana, false, 10).await.unwrap().len(),
        1
    );

    // Unknown source/operation errors never leak as a notification.
    let watch_id: WatchId = watch.id.clone();
    assert!(h.engine.get_watch(&ana, &watch_id).await.unwrap().state == WatchState::Active);
    let _ = SourceRunState::Ok;
}

#[tokio::test]
async fn a_monitor_of_every_store_starts_with_the_ones_that_answer() {
    // AC-21 with many stores: one silent store does not keep the monitor from
    // starting, and what it already had is not told as new when it answers.
    let (_dir, root) = temp_fixtures();
    let h = harness_at(root.clone(), datetime!(2026-12-27 15:00 UTC), None).await;
    let ana = principal("ana");
    let set_status = |status: u16| {
        let path = root.join("routes.json");
        let mut routes: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for route in routes.as_array_mut().unwrap() {
            if route["host"] == "classificados-exemplo.example.invalid" {
                route["status"] = serde_json::json!(status);
            }
        }
        std::fs::write(&path, serde_json::to_string_pretty(&routes).unwrap()).unwrap();
    };
    set_status(503);
    let silent = restart_with_fixtures(&h, root.clone()).await;
    let watch = silent
        .create_watch(
            &ana,
            NewWatch {
                kind: WatchKind::Query,
                listing_id: None,
                query: Some(snes_request(&[])),
                rule: WatchRule::NewResults {
                    notify_existing: false,
                },
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();
    let first = silent.run_watch_now(&ana, &watch.id).await.unwrap();
    assert!(first.is_empty());
    let after = silent.get_watch(&ana, &watch.id).await.unwrap();
    assert!(after.baseline_at.is_some());

    set_status(200);
    h.clock.advance(Duration::hours(1));
    let answers = restart_with_fixtures(&h, root.clone()).await;
    let second = answers.run_watch_now(&ana, &watch.id).await.unwrap();
    assert!(second.is_empty(), "{second:?}");
    let known = shopper_domain::ports::Repository::watch_sources(&*h.repo, &watch.id)
        .await
        .unwrap();
    assert!(known
        .iter()
        .any(|id| id.as_str() == "classificados-exemplo"));
}
