//! Vender: the drafts of what the person wants to sell. Here they confirm
//! what an agent said, say where a photo is from, see what others ask, and
//! copy a ready draft to take it to a store by hand.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use maud::{html, Html};
use serde::Deserialize;
use shopper_domain::auth::Principal;
use shopper_domain::drafts::{
    DraftPatch, DraftPhoto, FactKind, PhotoOrigin, Problem, SaleDraft, MAX_PHOTOS, MAX_TEXT_CHARS,
    MAX_TITLE_CHARS,
};
use shopper_domain::{DraftId, ErrorCode, PhotoId};
use shopper_engine::market::MarketPrices;
use shopper_engine::{Engine, EngineError};

use crate::caller::{session, Caller};
use crate::shell::{
    ago, condition_name, count, icon, layout, money, money_or_unknown, offer_card, Frame, Shell,
};
use crate::{
    forbidden_page, html_response, not_found_page, parse_brl, redirect, shell_for, to_login,
    verify_csrf, EngineState, FormData,
};

/// Several photos of a telephone in one form.
pub(crate) const MAX_UPLOAD_BYTES: usize = 60 * 1024 * 1024;
/// How long the page waits for the stores to say what others ask.
const MARKET_WAIT: Duration = Duration::from_secs(6);

fn frame<'a>(title: &'a str) -> Frame<'a> {
    Frame {
        title,
        active: "sell",
        ..Default::default()
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct DraftQuery {
    #[serde(default)]
    said: Option<String>,
    /// What to look for in the stores.
    #[serde(default)]
    q: Option<String>,
}

fn said(word: Option<&str>) -> Html {
    let (good, text) = match word.unwrap_or_default() {
        "guardado" => (true, "Guardado."),
        "apagado" => (true, "Rascunho apagado."),
        "mudou" => (false, "Um agente mudou este rascunho depois que você abriu a página. Nada foi guardado. Confira e tente de novo."),
        "dados" => (false, "Nada foi guardado. Confira o preço, como 250,00, e o tamanho dos textos."),
        "foto" => (false, "Uma foto não pôde ser lida. Use JPEG ou PNG de até 15 MB."),
        "cheio" => (false, "Não cabe mais. Apague um rascunho ou remova uma foto antes."),
        _ => return html! {},
    };
    html! {
        @if good { p.notice data-good="true" role="status" { (text) } }
        @else { p.notice role="alert" { (text) } }
    }
}

fn word_of(error: &EngineError) -> &'static str {
    match error.code() {
        ErrorCode::Conflict => "mudou",
        ErrorCode::LimitExceeded => "cheio",
        ErrorCode::PayloadTooLarge => "foto",
        _ => "dados",
    }
}

fn photo_src(draft: &DraftId, photo: &PhotoId) -> String {
    format!("/sell/{draft}/photos/{photo}")
}

// ---------------------------------------------------------------------------
// The list
// ---------------------------------------------------------------------------

pub(crate) async fn list(
    State(engine): State<EngineState>,
    caller: Caller,
    Query(query): Query<DraftQuery>,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let Ok(drafts) = engine.sale_drafts(&principal).await else {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    };
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    let body = html! {
        div.page-head { h1 { "Vender" } p.tally { (count(drafts.len(), "rascunho", "rascunhos")) } }
        (said(query.said.as_deref()))
        form.fields.in-line.begin method="post" action="/ui/sell" {
            input type="hidden" name="_csrf" value=(shell.csrf);
            label { span { "O que você quer vender" } input type="text" name="title" maxlength=(MAX_TITLE_CHARS) required autocomplete="off" placeholder="Marca, modelo e o que o identifica"; }
            button.main-button type="submit" { "Criar rascunho" }
        }
        @if drafts.is_empty() {
            div.nothing { h2 { "Nenhum rascunho" } p { "Crie um acima, ou peça a um agente seu. Um rascunho fica só aqui: nada vai para uma loja." } }
        } @else {
            ul.offers { @for draft in &drafts { li { (card(&shell, draft)) } } }
        }
    };
    html_response(StatusCode::OK, layout(&frame("Vender"), &shell, body))
}

fn title_of(draft: &SaleDraft) -> &str {
    match draft.body.title.as_str() {
        "" => "Sem título",
        title => title,
    }
}

fn card(shell: &Shell, draft: &SaleDraft) -> Html {
    let missing = draft.problems().len();
    html! {
        article.offer {
            div.plate {
                @if let Some(photo) = draft.photos.first() {
                    img src=(photo_src(&draft.id, &photo.id)) alt="" loading="lazy" decoding="async";
                }
                span.no-photo { (icon("photo")) "Sem foto" }
            }
            div.offer-body {
                p.price.none[draft.body.price.is_none()] { (money_or_unknown(draft.body.price.as_ref())) }
                h3 { a href=(format!("/sell/{}", draft.id)) { (title_of(draft)) } }
                p.facts.state {
                    i.dot data-tone=(if missing == 0 { "good" } else { "bad" }) {}
                    b { @if missing == 0 { "Pronto" } @else { (count(missing, "pendência", "pendências")) } }
                }
                p.facts.quiet {
                    @if let Some(agent) = &draft.agent_name { "Agente " (agent) " · " }
                    (ago(shell.now, draft.updated_at))
                }
            }
        }
    }
}

pub(crate) async fn begin(
    State(engine): State<EngineState>,
    caller: Caller,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let patch = DraftPatch {
        title: form.get("title").map(str::to_owned),
        ..Default::default()
    };
    match engine.create_sale_draft(&principal, patch).await {
        Ok(draft) => redirect(&format!("/sell/{}", draft.id)),
        Err(error) => redirect(&format!("/sell?said={}", word_of(&error))),
    }
}

// ---------------------------------------------------------------------------
// One draft
// ---------------------------------------------------------------------------

pub(crate) async fn one(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(query): Query<DraftQuery>,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let asked = query.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    if asked.is_some() && caller.is_ahead() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let draft = match DraftId::parse(&id) {
        Ok(id) => engine.sale_draft(&principal, &id).await,
        Err(_) => return not_found_page("Rascunho não encontrado."),
    };
    let Ok(draft) = draft else {
        return not_found_page("Rascunho não encontrado.");
    };
    let market = market_for(&engine, &principal, &draft, asked).await;
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    let words = asked.unwrap_or(&draft.body.title);
    let problems = draft.problems();
    let body = html! {
        nav.crumbs { a.text-link href="/sell" { (icon("back")) "Vender" } }
        (said(query.said.as_deref()))
        div.offer-page.selling {
            div.offer-main {
                (photos(&shell, &draft))
                (words_form(&shell, &draft))
                (market_part(&shell, &draft, words, market.as_ref()))
            }
            aside.buy.glass aria-label="Situação do rascunho" { (standing(&shell, &draft, &problems)) }
        }
    };
    html_response(
        StatusCode::OK,
        layout(&frame(title_of(&draft)), &shell, body),
    )
}

/// What others ask: from the stores when the person asks for it, otherwise
/// only what an earlier search left here.
async fn market_for(
    engine: &Arc<Engine>,
    principal: &Principal,
    draft: &SaleDraft,
    asked: Option<&str>,
) -> Option<MarketPrices> {
    let condition = draft.body.condition();
    let market = match asked {
        Some(query) => engine
            .suggest_price(principal, query, condition, &[], MARKET_WAIT)
            .await
            .ok(),
        None if draft.body.title.is_empty() => None,
        None => engine
            .seen_prices(principal, &draft.body.title, condition)
            .await
            .ok()
            .flatten(),
    }?;
    // Most stores do not say the condition. Too few that do leave the prices
    // of all, and the page says that they are of all.
    if market.condition.is_some() && market.middle.is_none() {
        let all = engine.seen_prices(principal, &market.query, None).await;
        if let Ok(Some(all)) = all {
            if all.middle.is_some() {
                return Some(all);
            }
        }
    }
    Some(market)
}

fn fact_name(kind: FactKind) -> &'static str {
    match kind {
        FactKind::Condition => "Condição",
        FactKind::Original => "Original",
        FactKind::Sealed => "Lacrado",
        FactKind::Warranty => "Garantia",
        FactKind::Invoice => "Nota fiscal",
        FactKind::Voltage => "Voltagem",
        FactKind::Capacity => "Capacidade",
        FactKind::Defects => "Defeitos",
    }
}

fn fact_named(name: Option<&str>) -> &'static str {
    FactKind::ALL
        .into_iter()
        .find(|kind| Some(kind.as_str()) == name)
        .map_or("Fato", fact_name)
}

/// What to do about a problem, and the part of the page where it is done.
fn problem_words(problem: &Problem) -> (&'static str, String) {
    let fact = || fact_named(problem.about).to_lowercase();
    match problem.code {
        "no_title" => ("#words", "Escreva o título".to_owned()),
        "no_text" => ("#words", "Escreva a descrição".to_owned()),
        "no_price" => ("#words", "Diga o preço".to_owned()),
        "no_condition" => ("#facts", "Diga a condição".to_owned()),
        "no_photo" => ("#photos", "Ponha ao menos uma foto".to_owned()),
        "photo_not_seen" => ("#photos", "Diga de onde veio cada foto".to_owned()),
        "unconfirmed_fact" => ("#facts", format!("Confirme: {}", fact())),
        "claim_without_fact" => (
            "#facts",
            format!("O texto fala de {}: preencha o fato", fact()),
        ),
        "personal_data" => (
            "#words",
            "Tire do texto telefone, e-mail, endereço, link ou documento".to_owned(),
        ),
        _ => ("#words", "Confira o rascunho".to_owned()),
    }
}

fn copyable(id: &str, label: &str, value: &str, rows: Option<usize>) -> Html {
    html! {
        div.copyable {
            label for=(id) { (label) }
            @match rows {
                Some(rows) => { textarea id=(id) readonly rows=(rows) { (value) } }
                None => { input id=(id) type="text" readonly value=(value); }
            }
            button.quiet-button type="button" data-copy=(id) { "Copiar" }
        }
    }
}

/// How far the draft is, and what to do with it when it is done.
fn standing(shell: &Shell, draft: &SaleDraft, problems: &[Problem]) -> Html {
    let body = &draft.body;
    let parts = [
        ("Fotos", "#photos"),
        ("Texto e preço", "#words"),
        ("Fatos", "#facts"),
    ]
    .map(|(name, part)| {
        let done = !problems
            .iter()
            .any(|problem| problem_words(problem).0 == part);
        (name, part, done)
    });
    html! {
        h1 { (title_of(draft)) }
        p.price.none[body.price.is_none()] { (money_or_unknown(body.price.as_ref())) }
        ol.progress {
            @for (name, part, done) in parts {
                li data-done=(if done { "true" } else { "false" }) {
                    a href=(part) { (name) i.sr { @if done { ", pronto" } @else { ", falta" } } }
                }
            }
        }
        @if problems.is_empty() {
            p.notice data-good="true" { "Pronto. Copie para a loja em que você vai anunciar." }
            (copyable("copy-title", "Título", &body.title, None))
            (copyable("copy-text", "Descrição", &body.text, Some(6)))
            @if let Some(price) = &body.price {
                (copyable("copy-price", "Preço", money(price).trim_start_matches("R$ "), None))
            }
            p.muted { "As fotos se baixam uma a uma, em Fotos. Nada é publicado daqui." }
        } @else {
            ul.missing {
                @for problem in problems {
                    @let (part, words) = problem_words(problem);
                    li { a href=(part) { (words) } }
                }
            }
        }
        p.seen {
            @if let Some(agent) = &draft.agent_name { "Começado pelo agente " (agent) " · " }
            "mudou " (ago(shell.now, draft.updated_at))
        }
        details.act {
            summary { "Apagar rascunho" }
            form method="post" action=(format!("/ui/sell/{}", draft.id)) {
                input type="hidden" name="_csrf" value=(shell.csrf);
                p.muted { "Apaga também as fotos. Não tem volta." }
                button.quiet-button.wide type="submit" name="action" value="delete" { "Apagar" }
            }
        }
    }
}

fn photos(shell: &Shell, draft: &SaleDraft) -> Html {
    html! {
        section.block #photos {
            h2 { "Fotos" }
            @if !draft.photos.is_empty() {
                ul.shots {
                    @for (index, photo) in draft.photos.iter().enumerate() { li { (shot(shell, draft, photo, index + 1)) } }
                }
            }
            @if draft.photos.len() < MAX_PHOTOS {
                form.fields.in-line method="post" enctype="multipart/form-data" action=(format!("/ui/sell/{}/photos", draft.id)) {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    label { span { "De onde são" } select name="origin" {
                        option value="mine" { "Eu tirei" }
                        option value="allowed" { "Tenho autorização de quem tirou" }
                    } }
                    label { span { "Arquivos JPEG ou PNG" } input type="file" name="photo" accept="image/jpeg,image/png" multiple required; }
                    button.quiet-button type="submit" { "Guardar fotos" }
                }
                p.muted { "A foto é gravada sem o lugar e os outros dados que a câmera põe nela." }
            }
        }
    }
}

fn shot(shell: &Shell, draft: &SaleDraft, photo: &DraftPhoto, number: usize) -> Html {
    let src = photo_src(&draft.id, &photo.id);
    let act = |action: &str, label: &str| {
        html! { button.quiet-button type="submit" name="action" value=(action) { (label) } }
    };
    html! {
        a.plate href=(src) target="_blank" { img src=(src) alt=(format!("Foto {number}")) loading="lazy" decoding="async"; }
        p.facts {
            @match photo.origin {
                Some(PhotoOrigin::Mine) => "Você tirou",
                Some(PhotoOrigin::Allowed) => "Com autorização",
                None => b.warn { "Enviada por um agente. De onde é?" },
            }
        }
        form method="post" action=(format!("/ui/sell/{}", draft.id)) {
            input type="hidden" name="_csrf" value=(shell.csrf);
            input type="hidden" name="photo" value=(photo.id);
            @if photo.origin.is_none() { (act("photo_mine", "Eu tirei")) (act("photo_allowed", "Tenho autorização")) }
            @else { a.quiet-button href=(src) download=(format!("foto-{number}.jpg")) { "Baixar" } }
            (act("photo_out", "Remover"))
        }
    }
}

fn words_form(shell: &Shell, draft: &SaleDraft) -> Html {
    let body = &draft.body;
    let price = body
        .price
        .as_ref()
        .map(|price| money(price).trim_start_matches("R$ ").to_owned());
    html! {
        form.draft method="post" action=(format!("/ui/sell/{}", draft.id)) {
            input type="hidden" name="_csrf" value=(shell.csrf);
            input type="hidden" name="seen" value=(draft.updated_at.unix_timestamp_nanos());
            // The Enter key presses the first button of a form.
            button.sr type="submit" name="action" value="save" tabindex="-1" aria-hidden="true" { "Guardar" }
            section.block #words {
                h2 { "Anúncio" }
                @if !body.notes.is_empty() { p.muted { "Suas palavras: “" (body.notes) "”" } }
                div.fields {
                    label { span { "Título" } input type="text" name="title" maxlength=(MAX_TITLE_CHARS) value=(body.title) autocomplete="off"; }
                    label { span { "Descrição" } textarea name="text" rows="8" maxlength=(MAX_TEXT_CHARS) { (body.text) } }
                    div.fields.in-line {
                        label { span { "Preço (R$)" } input type="text" name="price" inputmode="decimal" placeholder="250,00" value=[price]; }
                        label { span { "Quantidade" } input type="number" name="quantity" min="1" max="99" value=(body.quantity); }
                        label { span { "Categoria" } input type="text" name="category" maxlength=(MAX_TITLE_CHARS) value=(body.category) autocomplete="off"; }
                    }
                }
            }
            section.block #facts {
                h2 { "Fatos" }
                p.muted { "O comprador pode cobrar o que está aqui. O que um agente disse só vale depois que você confirmar." }
                div.fact-list { @for kind in FactKind::ALL { (fact_field(draft, kind)) } }
                button.main-button.own-width type="submit" name="action" value="save" { "Guardar" }
            }
        }
    }
}

fn fact_field(draft: &SaleDraft, kind: FactKind) -> Html {
    let fact = draft.body.facts.get(&kind);
    let value = fact.map_or("", |fact| fact.value.as_str());
    let name = format!("fact_{}", kind.as_str());
    let choices: &[(&str, &str)] = match kind {
        FactKind::Condition => &[
            ("new", condition_name("new")),
            ("used", condition_name("used")),
            ("refurbished", condition_name("refurbished")),
            ("for_parts", condition_name("for_parts")),
        ],
        FactKind::Original | FactKind::Sealed | FactKind::Invoice => {
            &[("sim", "Sim"), ("não", "Não")]
        }
        _ => &[],
    };
    let hint = match kind {
        FactKind::Warranty => "3 meses, com a loja",
        FactKind::Voltage => "127 V, 220 V ou bivolt",
        FactKind::Capacity => "1 TB, 12 kg",
        _ => "O que um comprador precisa saber",
    };
    html! {
        div.fact data-open=[fact.is_some_and(|fact| !fact.confirmed).then_some("true")] {
            label {
                span { (fact_name(kind)) }
                @if choices.is_empty() {
                    input type="text" name=(name) value=(value) maxlength="120" placeholder=(hint) autocomplete="off";
                } @else {
                    select name=(name) {
                        option value="" { "Não dito" }
                        @for (key, words) in choices { option value=(key) selected[*key == value] { (words) } }
                        // In the words of an agent.
                        @if !value.is_empty() && !choices.iter().any(|(key, _)| *key == value) { option value=(value) selected { (value) } }
                    }
                }
            }
            @if fact.is_some_and(|fact| !fact.confirmed) {
                button.quiet-button type="submit" name="confirm" value=(kind.as_str()) { (icon("check")) "Confirmar" }
                small { "Dito por um agente" }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// What others ask
// ---------------------------------------------------------------------------

fn market_part(
    shell: &Shell,
    draft: &SaleDraft,
    words: &str,
    market: Option<&MarketPrices>,
) -> Html {
    let here = format!("/sell/{}", draft.id);
    html! {
        section.block #market {
            h2 { "O que outros pedem" }
            form.fields.in-line method="get" action=(format!("{here}#market")) {
                label { span { "Buscar nas lojas" } input type="search" name="q" value=(words) maxlength="256" required; }
                button.quiet-button type="submit" { (icon("search")) "Ver preços" }
            }
            @if let Some(market) = market {
                @let seen = market.comparable + market.left_out.values().sum::<usize>();
                @if market.running { p.notice { "Algumas lojas ainda respondem. Toque em Ver preços de novo para contar todas." } }
                @match &market.middle {
                    Some(middle) => {
                        p.middle { "Metade pede entre " b { (money(&middle.quarter)) } " e " b { (money(&middle.three_quarters)) } }
                        (strip(market, draft))
                    }
                    None if market.comparable == 0 => p.muted { "Nenhum anúncio comparável. Tente só a marca e o modelo." },
                    None => p.muted { (count(market.comparable, "anúncio comparável", "anúncios comparáveis")) ": poucos para dizer um preço do meio." },
                }
                p.muted {
                    (count(market.comparable, "comparável", "comparáveis")) " de " (count(seen, "anúncio visto", "anúncios vistos"))
                    @if let Some(condition) = market.condition { ", só " (condition_name(condition.as_str()).to_lowercase()) }
                    ". Ficam de fora outras palavras, lances, parcelas e anúncios repetidos."
                }
                @if let (None, Some(condition)) = (market.condition, draft.body.condition()) {
                    p.notice { "Poucas lojas dizem a condição: estes preços são de todas elas, não só de " (condition_name(condition.as_str()).to_lowercase()) "." }
                }
                @if !market.examples.is_empty() {
                    ul.rail.offers { @for card in &market.examples { (offer_card(card, shell, &here, false)) } }
                }
            } @else {
                p.muted { "Mostra o que as lojas pedem agora por algo igual, com o link de cada anúncio." }
            }
        }
    }
}

const W: i64 = 640;
const H: i64 = 84;
const EDGE: i64 = 14;

/// Every comparable price on one line, the middle half as a band, and the
/// price of the draft over it.
fn strip(market: &MarketPrices, draft: &SaleDraft) -> Html {
    let (Some(middle), Some(lowest), Some(highest)) =
        (&market.middle, &market.lowest, &market.highest)
    else {
        return html! {};
    };
    let mine = draft
        .body
        .price
        .as_ref()
        .filter(|price| price.currency() == lowest.currency());
    let own = mine.map(|price| price.minor_units());
    let low = own.unwrap_or(i64::MAX).min(lowest.minor_units());
    let high = own.unwrap_or(0).max(highest.minor_units());
    let x = |cents: i64| match high - low {
        0 => W / 2,
        span => {
            let at = i128::from(cents - low) * i128::from(W - 2 * EDGE) / i128::from(span);
            EDGE + i64::try_from(at).unwrap_or(0)
        }
    };
    let (from, to) = (
        x(middle.quarter.minor_units()),
        x(middle.three_quarters.minor_units()),
    );
    let at = x(middle.median.minor_units());
    html! {
        figure.chart.strip {
            svg viewBox=(format!("0 0 {W} {H}")) role="img"
                aria-label=(format!("{} preços, de {} a {}, com {} no meio", market.prices.len(), money(lowest), money(highest), money(&middle.median))) {
                path.grid d=(format!("M{EDGE} 50H{}", W - EDGE)) {}
                rect.band x=(from) y="32" width=((to - from).max(2)) height="36" rx="6" {}
                @for cents in &market.prices { circle.one cx=(x(*cents)) cy="50" r="6" {} }
                path.line d=(format!("M{at} 26V74")) {}
                @if let Some(own) = own { path.mine d=(format!("M{0} 24l-9 -14h18z", x(own))) {} }
            }
            dl.ends {
                div { dt { "Menor" } dd { (money(lowest)) } }
                div { dt { "Meio" } dd { b { (money(&middle.median)) } } }
                div { dt { "Maior" } dd { (money(highest)) } }
            }
            @if let Some(mine) = mine { figcaption { span.key { "Seu preço: " b { (money(mine)) } } } }
        }
    }
}

// ---------------------------------------------------------------------------
// The forms
// ---------------------------------------------------------------------------

/// The patch in the form, or `None` when a price is not one.
fn patch_of(form: &FormData) -> Option<DraftPatch> {
    let text = |name: &str| form.get(name).map(str::to_owned);
    let facts: BTreeMap<FactKind, String> = FactKind::ALL
        .into_iter()
        .filter_map(|kind| Some((kind, text(&format!("fact_{}", kind.as_str()))?)))
        .collect();
    Some(DraftPatch {
        title: text("title"),
        text: text("text"),
        category: text("category"),
        price: parse_brl(form.get("price").unwrap_or("")).ok()?,
        quantity: match form.get("quantity") {
            Some(quantity) => Some(quantity.trim().parse().ok()?),
            None => None,
        },
        notes: None,
        facts,
    })
}

async fn save(
    engine: &Engine,
    principal: &Principal,
    id: &DraftId,
    form: &FormData,
) -> Result<String, EngineError> {
    let Some(patch) = patch_of(form) else {
        return Ok(format!("/sell/{id}?said=dados"));
    };
    let seen = form
        .get("seen")
        .and_then(|seen| seen.parse().ok())
        .and_then(|seen| time::OffsetDateTime::from_unix_timestamp_nanos(seen).ok());
    let confirmed = FactKind::ALL
        .into_iter()
        .find(|kind| form.get("confirm") == Some(kind.as_str()));
    let draft = engine.update_sale_draft(principal, id, patch, seen).await?;
    if let Some(kind) = confirmed {
        // What the person had in the field when they pressed the button.
        if let Some(fact) = draft.body.facts.get(&kind) {
            engine
                .confirm_draft_fact(principal, id, kind, &fact.value)
                .await?;
        }
        return Ok(format!("/sell/{id}#facts"));
    }
    Ok(format!("/sell/{id}?said=guardado"))
}

pub(crate) async fn change(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let Ok(id) = DraftId::parse(&id) else {
        return not_found_page("Rascunho não encontrado.");
    };
    let photo = form.get("photo").and_then(|id| PhotoId::parse(id).ok());
    let origin = match form.get("action") {
        Some("photo_mine") => Some(PhotoOrigin::Mine),
        Some("photo_allowed") => Some(PhotoOrigin::Allowed),
        _ => None,
    };
    let done = match (form.get("action"), photo) {
        (Some("delete"), _) => engine
            .delete_sale_draft(&principal, &id)
            .await
            .map(|()| "/sell?said=apagado".to_owned()),
        (Some("photo_mine" | "photo_allowed" | "photo_out"), Some(photo)) => engine
            .judge_draft_photo(&principal, &id, &photo, origin)
            .await
            .map(|()| format!("/sell/{id}#photos")),
        _ => save(&engine, &principal, &id, &form).await,
    };
    match done {
        Ok(to) => redirect(&to),
        Err(error) if error.code() == ErrorCode::NotFound => {
            not_found_page("Rascunho não encontrado.")
        }
        Err(error) => redirect(&format!("/sell/{id}?said={}", word_of(&error))),
    }
}

pub(crate) async fn add_photos(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    mut parts: Multipart,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let Ok(id) = DraftId::parse(&id) else {
        return not_found_page("Rascunho não encontrado.");
    };
    let mut signed = false;
    let mut origin = PhotoOrigin::Mine;
    let mut word = "";
    while let Ok(Some(part)) = parts.next_field().await {
        let name = part.name().unwrap_or("").to_owned();
        let Ok(value) = part.bytes().await else {
            word = "foto";
            break;
        };
        match name.as_str() {
            "_csrf" => {
                let pairs = vec![(
                    "_csrf".to_owned(),
                    String::from_utf8_lossy(&value).into_owned(),
                )];
                signed = verify_csrf(&token, &FormData { pairs });
            }
            "origin" if value[..] == *b"allowed" => origin = PhotoOrigin::Allowed,
            // The signature comes first in the form of the page.
            "photo" if signed && !value.is_empty() => {
                let kept = engine
                    .add_draft_photo(&principal, &id, value.into(), Some(origin))
                    .await;
                if let Err(error) = kept {
                    word = match error.code() {
                        ErrorCode::LimitExceeded => "cheio",
                        _ => "foto",
                    };
                    break;
                }
            }
            _ => {}
        }
    }
    if !signed {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    match word {
        "" => redirect(&format!("/sell/{id}#photos")),
        word => redirect(&format!("/sell/{id}?said={word}")),
    }
}

pub(crate) async fn photo(
    State(engine): State<EngineState>,
    caller: Caller,
    Path((draft, photo)): Path<(String, String)>,
) -> Response {
    let Some((principal, _)) = session(&engine, &caller).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let (Ok(draft), Ok(photo)) = (DraftId::parse(&draft), PhotoId::parse(&photo)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match engine.draft_photo(&principal, &draft, &photo).await {
        Ok(jpeg) => (
            [
                (CONTENT_TYPE, HeaderValue::from_static("image/jpeg")),
                (
                    CACHE_CONTROL,
                    HeaderValue::from_static("private, max-age=86400"),
                ),
            ],
            jpeg,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}
