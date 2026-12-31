//! What an agent prepares for the person to sell, and what others ask for it.

mod common;

use std::time::Duration;

use common::{harness, harness_at, principal, temp_fixtures, Harness};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::drafts::{DraftPatch, FactKind, PhotoOrigin, SaleDraft};
use shopper_domain::ports::DraftRepository;
use shopper_domain::{Condition, Currency, ErrorCode, ListingDraft, Money, SourceId};
use shopper_engine::EngineError;
use time::macros::datetime;

fn brl(cents: i64) -> Money {
    Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()
}

fn store() -> SourceId {
    SourceId::parse("loja-exemplo").unwrap()
}

async fn an_agent(h: &Harness, name: &str) -> Principal {
    let person = principal("ana").person_id;
    let scopes = vec![Scope::ListingsRead, Scope::DraftsWrite];
    let (_, token) = h
        .engine
        .create_agent_token(person, name.into(), scopes)
        .await
        .unwrap();
    h.engine.authenticate(&token).await.unwrap().unwrap()
}

fn console() -> DraftPatch {
    DraftPatch {
        title: Some("SNES com dois controles".into()),
        text: Some("Funciona bem, com marcas de uso.".into()),
        price: Some(brl(25_000)),
        facts: [(FactKind::Condition, "used".to_owned())].into(),
        ..Default::default()
    }
}

fn a_photo() -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(60, 40)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    png.into_inner()
}

fn code<T: std::fmt::Debug>(answer: Result<T, EngineError>) -> ErrorCode {
    answer.unwrap_err().code()
}

#[tokio::test]
async fn an_agent_prepares_a_draft_and_only_the_person_makes_it_ready() {
    let h = harness().await;
    let ana = principal("ana");
    let agent = an_agent(&h, "assistente").await;
    let draft = h.engine.create_sale_draft(&agent, console()).await.unwrap();
    assert_eq!(draft.agent_name.as_deref(), Some("assistente"));
    // What the agent says of a photo is not kept.
    let photo = h
        .engine
        .add_draft_photo(&agent, &draft.id, a_photo(), Some(PhotoOrigin::Mine))
        .await
        .unwrap();
    assert_eq!((photo.origin, photo.by_agent), (None, true));

    let missing = |draft: &SaleDraft| -> Vec<&'static str> {
        draft.problems().iter().map(|p| p.code).collect()
    };
    let now = h.engine.sale_draft(&agent, &draft.id).await.unwrap();
    assert_eq!(missing(&now), ["photo_not_seen", "unconfirmed_fact"]);

    let condition = FactKind::Condition;
    let own = h
        .engine
        .confirm_draft_fact(&agent, &draft.id, condition, "used")
        .await;
    assert_eq!(code(own), ErrorCode::Forbidden);
    let mine = Some(PhotoOrigin::Mine);
    let own = h
        .engine
        .judge_draft_photo(&agent, &draft.id, &photo.id, mine)
        .await;
    assert_eq!(code(own), ErrorCode::Forbidden);

    h.engine
        .confirm_draft_fact(&ana, &draft.id, condition, "used")
        .await
        .unwrap();
    h.engine
        .judge_draft_photo(&ana, &draft.id, &photo.id, mine)
        .await
        .unwrap();
    let now = h.engine.sale_draft(&ana, &draft.id).await.unwrap();
    assert!(now.is_ready(), "{:?}", now.problems());

    // Another person has nothing here.
    let rui = principal("rui");
    let other = h.engine.sale_draft(&rui, &draft.id).await;
    assert_eq!(code(other), ErrorCode::NotFound);
    let other = h.engine.draft_photo(&rui, &draft.id, &photo.id).await;
    assert_eq!(code(other), ErrorCode::NotFound);
    assert!(h.engine.sale_drafts(&rui).await.unwrap().is_empty());
}

#[tokio::test]
async fn nobody_writes_over_what_they_did_not_see_and_an_agent_deletes_only_its_own() {
    let h = harness().await;
    let ana = principal("ana");
    let agent = an_agent(&h, "assistente").await;
    let draft = h.engine.create_sale_draft(&ana, console()).await.unwrap();
    // The person said it: it is confirmed from the start.
    assert!(draft.body.facts[&FactKind::Condition].confirmed);
    h.clock.advance(time::Duration::minutes(1));
    let title = DraftPatch {
        title: Some("SNES completo".into()),
        ..Default::default()
    };
    h.engine
        .update_sale_draft(&agent, &draft.id, title.clone(), None)
        .await
        .unwrap();
    let stale = h
        .engine
        .update_sale_draft(&ana, &draft.id, console(), Some(draft.updated_at))
        .await;
    assert_eq!(code(stale), ErrorCode::Conflict);
    let now = h.engine.sale_draft(&ana, &draft.id).await.unwrap();
    assert_eq!(now.body.title, "SNES completo");
    // Only what the patch names changed.
    assert_eq!(now.body.price, Some(brl(25_000)));

    let deleted = h.engine.delete_sale_draft(&agent, &draft.id).await;
    assert_eq!(code(deleted), ErrorCode::Forbidden);
    let its_own = h.engine.create_sale_draft(&agent, title).await.unwrap();
    h.engine
        .delete_sale_draft(&agent, &its_own.id)
        .await
        .unwrap();
    h.engine.delete_sale_draft(&ana, &draft.id).await.unwrap();
    assert!(h.engine.sale_drafts(&ana).await.unwrap().is_empty());

    let dollars = DraftPatch {
        price: Some(Money::new(Currency::parse("USD").unwrap(), 100).unwrap()),
        ..Default::default()
    };
    let refused = h.engine.create_sale_draft(&agent, dollars).await;
    assert_eq!(code(refused), ErrorCode::UnsupportedCurrency);
}

#[tokio::test]
async fn a_draft_nobody_touched_for_90_days_goes_with_its_photos() {
    let h = harness().await;
    let ana = principal("ana");
    let draft = h.engine.create_sale_draft(&ana, console()).await.unwrap();
    h.clock.advance(time::Duration::days(60));
    let photo = h
        .engine
        .add_draft_photo(&ana, &draft.id, a_photo(), Some(PhotoOrigin::Mine))
        .await
        .unwrap();
    // The photo was a change.
    h.clock.advance(time::Duration::days(89));
    h.engine.forget_by_date().await.unwrap();
    assert!(h.engine.sale_draft(&ana, &draft.id).await.is_ok());
    h.clock.advance(time::Duration::days(2));
    h.engine.forget_by_date().await.unwrap();
    assert!(h.engine.sale_drafts(&ana).await.unwrap().is_empty());
    let bytes = h.repo.draft_photo(&ana.person_id, &draft.id, &photo.id);
    assert!(bytes.await.unwrap().is_none());
}

#[tokio::test]
async fn the_middle_price_is_told_only_with_enough_offers_like_it() {
    let (_dir, root) = temp_fixtures();
    let h = harness_at(root.clone(), datetime!(2026-12-27 15:00 UTC), None).await;
    let ana = principal("ana");
    let wait = Duration::from_secs(20);
    let used = Some(Condition::Used);
    assert!(h
        .engine
        .seen_prices(&ana, "snes", used)
        .await
        .unwrap()
        .is_none());
    let few = h
        .engine
        .suggest_price(&ana, "snes", used, &[store()], wait)
        .await
        .unwrap();
    assert_eq!((few.comparable, few.middle), (3, None));
    assert_eq!(few.prices, [22_000, 24_000, 109_990]);
    // The one for parts has no price; the sealed one is new.
    assert_eq!(few.left_out["no_price"], 1);
    assert_eq!(few.left_out["other_condition"], 1);
    assert!(few.examples.iter().all(|card| card.url.host().is_some()));

    let page = root.join("loja-exemplo/busca-snes-p2.html");
    let html = std::fs::read_to_string(&page).unwrap();
    let more: String = [("6", "260,00"), ("7", "300,00")]
        .map(|(n, price)| {
            format!(
                "<article class=\"offer\" data-id=\"snes-{n}\"><a class=\"details\" href=\"/item/snes-{n}\"><span class=\"name\">SNES {n}</span></a><span class=\"price\">R$ {price}</span><span class=\"condition\">Usado</span></article>"
            )
        })
        .concat();
    std::fs::write(&page, html.replace("</main>", &format!("{more}</main>"))).unwrap();
    h.clock.advance(time::Duration::hours(2));
    let enough = h
        .engine
        .suggest_price(&ana, "snes", used, &[store()], wait)
        .await
        .unwrap();
    assert_eq!(enough.prices, [22_000, 24_000, 26_000, 30_000, 109_990]);
    let middle = enough.middle.unwrap();
    assert_eq!(middle.median, brl(26_000));
    assert_eq!(
        (middle.quarter, middle.three_quarters),
        (brl(24_000), brl(30_000))
    );
}

#[tokio::test]
async fn a_seller_is_told_by_what_the_store_says_and_the_rest_is_named_as_not_stated() {
    let h = harness().await;
    let ana = principal("ana");
    let run = h.engine.open_search(&ana, "snes").await.unwrap();
    h.engine
        .wait_for_search(&run.id, Duration::from_secs(20))
        .await
        .unwrap();
    let mut ids = Vec::new();
    for (n, seller) in [(1, "Loja da Bia"), (2, "loja da bia"), (5, "Outra loja")] {
        let draft: ListingDraft = serde_json::from_value(serde_json::json!({
            "native_id": format!("snes-{n}"),
            "title": "SNES",
            "url": format!("https://loja-exemplo.example.invalid/item/snes-{n}"),
            "price": { "currency": "BRL", "minor_units": 20_000 + n },
            "price_kind": "fixed",
            "seller": { "name": seller },
        }))
        .unwrap();
        let now = h.engine.now();
        let kept = h
            .engine
            .repository()
            .record_listing(&store(), "public", &draft, now, "test")
            .await
            .unwrap();
        ids.push(kept.listing_id);
    }
    let seller = h.engine.seller_of(&ana, &ids[0]).await.unwrap();
    assert_eq!(seller.name.as_deref(), Some("Loja da Bia"));
    assert_eq!(seller.official_store, None);
    for field in ["official_store", "reputation", "sales", "since"] {
        assert!(seller.not_stated.contains(&field), "{field}");
    }
    let others: Vec<_> = seller.other_offers.iter().map(|o| &o.listing_id).collect();
    assert_eq!(others, [&ids[1]]);

    // One seller at one price is one offer, whatever the titles.
    let count = || async {
        let seen = h.engine.seen_prices(&ana, "snes", None).await.unwrap();
        let seen = seen.unwrap();
        (seen.comparable, seen.left_out.get("repeated").copied())
    };
    let (before, repeated) = count().await;
    assert_eq!(repeated, None);
    let mut again: ListingDraft = serde_json::from_value(serde_json::json!({
        "native_id": "snes-2",
        "title": "SNES",
        "url": "https://loja-exemplo.example.invalid/item/snes-2",
        "price": { "currency": "BRL", "minor_units": 20_001 },
        "price_kind": "fixed",
    }))
    .unwrap();
    again.seller = Some(shopper_domain::Seller {
        name: Some("LOJA DA BIA".into()),
        public_id: None,
    });
    h.clock.advance(time::Duration::minutes(1));
    h.engine
        .repository()
        .record_listing(&store(), "public", &again, h.engine.now(), "test")
        .await
        .unwrap();
    assert_eq!(count().await, (before - 1, Some(1)));

    // Silence about the delivery is not free delivery.
    let delivery = h.engine.delivery_of(&ana, &ids[0]).await.unwrap();
    assert_eq!((delivery.free, delivery.label), (None, None));
    assert_eq!(delivery.not_stated, ["label", "cost_to_a_place", "days"]);
}
