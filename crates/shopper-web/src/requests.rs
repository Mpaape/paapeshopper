//! Where a person answers what an agent asked for (ADR 0013): the requests,
//! the limits, the agents and the history. All but the history open only for
//! somebody paapeOS vouched for in that same request. The page of a request is
//! drawn from its fields; what a seller or an agent wrote is quoted and apart.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use maud::{html, Html};
use serde::Deserialize;
use shopper_domain::auth::{Principal, Scope, TokenKind, TokenRecord};
use shopper_domain::normalize::is_unseen;
use shopper_domain::ports::{ActivityQuery, AuditEntry};
use shopper_domain::requests::{
    ActionRequest, Change, Limit, Limits, ReadBefore, RequestBody, RequestContent, RequestKind,
    RequestRules, RequestState, MAX_REQUESTS_PER_AGENT_DAY,
};
use shopper_domain::{Money, RequestId, SourceId, TokenId};
use shopper_engine::activity::{doer, Doer, ACTIVITY_KINDS};
use shopper_engine::devices::{only_searches, Asker};
use shopper_engine::requests::person::{
    CodeProblem, Decision, LimitsSet, PersonAtPage, RequestPage, Yes,
};
use shopper_engine::requests::Asked;
use shopper_engine::sources::SourceView;
use shopper_engine::{Engine, EngineError};
use time::OffsetDateTime;

use crate::ask::Ask;
use crate::caller::{session, Caller};
use crate::shell::{
    ago, availability_name, condition_name, count, icon, layout, local_time, money, until, Frame,
    Shell,
};
use crate::{
    forbidden_page, html_response, not_found_page, pages, parse_brl, redirect, shell_for, to_login,
    verify_csrf, EngineState, FormData,
};

/// What an agent that only watches holds.
const READER: [Scope; 4] = [
    Scope::SourcesRead,
    Scope::ListingsRead,
    Scope::WatchesRead,
    Scope::WatchesWrite,
];
/// What the one that also asks holds besides. Scopes without a tool yet are
/// not given: they would begin to count by themselves in a later release.
const ASSISTANT: [Scope; 7] = [
    Scope::HistoryRead,
    Scope::FavoritesRead,
    Scope::FavoritesWrite,
    Scope::RequestsRead,
    Scope::BuyRequest,
    Scope::AskRequest,
    Scope::DraftsWrite,
];

const TITLE_CHARS: usize = 80;

/// A person at one of these pages.
struct Visit {
    me: PersonAtPage,
    principal: Principal,
    token: String,
}

/// Who opened the page, or what they see in its place. A session opened with a
/// token, of whatever kind, is not a person here.
async fn visit(engine: &Arc<Engine>, caller: &Caller) -> Result<Visit, Response> {
    let Some((principal, token)) = session(engine, caller).await else {
        return Err(to_login(caller));
    };
    let Some(person) = &caller.vouched else {
        let shell = shell_for(engine, caller, &principal, &token).await;
        let message = if caller.web.trust.is_some() {
            "Esta página abre só para quem entrou pelo paapeOS. Uma sessão aberta com token não vê nem confirma pedidos, limites e agentes."
        } else {
            "Este servidor não usa a entrada do paapeOS. Sem ela ninguém pode confirmar, e por isso nenhum agente pode pedir nada."
        };
        return Err(html_response(
            StatusCode::FORBIDDEN,
            pages::message_page(&shell, message),
        ));
    };
    Ok(Visit {
        me: PersonAtPage::vouched(principal.clone(), person.name.clone()),
        principal,
        token,
    })
}

impl Visit {
    async fn shell(&self, engine: &Arc<Engine>, caller: &Caller) -> Shell {
        shell_for(engine, caller, &self.principal, &self.token).await
    }
}

/// The same for a form, which must come from the page of this person.
async fn sent(
    engine: &Arc<Engine>,
    caller: &Caller,
    body: &Bytes,
) -> Result<(Visit, FormData), Response> {
    let visit = visit(engine, caller).await?;
    let form = FormData::parse(body);
    if !verify_csrf(&visit.token, &form) {
        return Err(forbidden_page(engine, caller, &visit.principal, &visit.token).await);
    }
    Ok((visit, form))
}

fn frame<'a>(title: &'a str, active: &'a str) -> Frame<'a> {
    Frame {
        title,
        active,
        ..Default::default()
    }
}

fn failed(shell: &Shell, error: &EngineError) -> Response {
    if error.code() == shopper_domain::ErrorCode::NotFound {
        return not_found_page("Pedido não encontrado.");
    }
    html_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        pages::message_page(
            shell,
            "Nada foi alterado: este servidor não conseguiu responder. Tente de novo em instantes.",
        ),
    )
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct SaidQuery {
    #[serde(default)]
    said: Option<String>,
}

/// What became of the last form, from its word in the address. A word that is
/// not here says nothing.
fn said(word: Option<&str>) -> Html {
    let (good, text) = match word.unwrap_or_default() {
        "recusado" => (true, "Pedido recusado. Nada foi feito na loja."),
        "cancelado" => (true, "Cancelado a tempo. Nada foi feito na loja."),
        "pago" => (true, "Anotado como comprado. O mesmo anúncio não pode ser pedido de novo por 7 dias."),
        "nao-comprado" => (true, "Anotado como não comprado. O valor não conta no mês."),
        "parado" => (true, "Tudo parado. Os pedidos que esperavam foram cancelados e nenhum agente pode pedir nada."),
        "ligado" => (true, "Os agentes podem pedir de novo, dentro dos limites."),
        "limites" => (true, "Limites guardados. Já valem."),
        "limites-depois" => (true, "O que ficou mais restrito já vale. O que ficou mais amplo passa a valer em 1 hora."),
        "valores" => (true, "Guardado."),
        "codigo-novo" => (true, "Código guardado."),
        "revogado" => (true, "Token revogado. O agente não entra mais."),
        "mudou" => (false, "A loja informou outra coisa depois que você abriu esta página. Nada foi confirmado. Confira o que está abaixo."),
        "esgotou" => (false, "O anúncio não está mais disponível na loja. Nada foi confirmado."),
        "cedo" => (false, "O botão foi apertado rápido demais. Nada foi confirmado. Leia e confirme de novo."),
        "preco" => (false, "O preço digitado não é o do pedido. Nada foi confirmado."),
        "codigo" => (false, "Código errado. Nada foi alterado."),
        "fechado" => (false, "Código errado cinco vezes. Ele fica fechado por 1 hora, e nada foi alterado."),
        "sem-codigo" => (false, "Escolha primeiro o seu código de confirmação, nesta página."),
        "codigo-curto" => (false, "O código precisa ter de 6 a 64 caracteres."),
        "limite" => (false, "O pedido não cabe mais nos seus limites. Nada foi confirmado."),
        "respondido" => (false, "Este pedido já não espera resposta."),
        "dados" => (false, "Confira os campos: valores em reais, como 300,00, a primeira hora antes da última, e ao menos um nome."),
        "nao-refeito" => (false, "Não foi possível pedir outra vez. Confira os limites e se o anúncio ainda está disponível."),
        _ => return html! {},
    };
    html! {
        @if good { p.notice data-good="true" role="status" { (text) } }
        @else { p.notice role="alert" { (text) } }
    }
}

fn code_word(problem: CodeProblem) -> &'static str {
    match problem {
        CodeProblem::NotSet => "sem-codigo",
        CodeProblem::Wrong => "codigo",
        CodeProblem::ClosedUntil(_) => "fechado",
        CodeProblem::Unfit => "codigo-curto",
    }
}

/// The links between these pages.
fn tabs(active: &str) -> Html {
    html! {
        nav.chips aria-label="Pedidos dos agentes" {
            @for (href, label, key) in [
                ("/requests", "Pedidos", "requests"),
                ("/limits", "Limites", "limits"),
                ("/agents", "Agentes", "agents"),
                ("/history", "Histórico", "history"),
            ] {
                a.quiet-button href=(href) aria-current=[(key == active).then_some("page")] { (label) }
            }
        }
    }
}

/// Text of a third party in a line of ours: quoted, cut, and without marks that
/// would turn the order of what comes after it.
fn quoted(text: &str) -> String {
    let seen = || text.chars().filter(|c| !is_unseen(*c));
    let short: String = seen().take(TITLE_CHARS).collect();
    let more = if seen().count() > TITLE_CHARS {
        "…"
    } else {
        ""
    };
    format!("“{short}{more}”")
}

fn state_words(request: &ActionRequest) -> (&'static str, &'static str) {
    match request.state {
        RequestState::Waiting => ("bad", "Espera você"),
        RequestState::Changed => ("bad", "Mudou e espera você"),
        RequestState::Confirmed => ("good", "Confirmado, começa em instantes"),
        RequestState::Running => ("good", "Em andamento"),
        RequestState::Opened if request.kind == RequestKind::Ask => {
            ("bad", "Falta dizer se você enviou")
        }
        RequestState::Opened => ("bad", "Falta dizer se você pagou"),
        RequestState::Done if request.kind == RequestKind::Purchase => {
            ("good", "Comprado por você")
        }
        RequestState::Done if request.kind == RequestKind::Ask => ("good", "Pergunta enviada"),
        RequestState::Done => ("good", "Feito"),
        RequestState::Undone if request.kind == RequestKind::Ask => ("off", "Pergunta não enviada"),
        RequestState::Undone => ("off", "Não comprado"),
        RequestState::Failed => ("bad", "Falhou"),
        RequestState::Uncertain => ("bad", "Não se sabe se foi feito"),
        RequestState::Refused => ("off", "Recusado por você"),
        RequestState::Expired => ("off", "Venceu sem resposta"),
        RequestState::Cancelled => ("off", "Cancelado"),
    }
}

/// What it is, in a sentence of this shop.
fn sentence(request: &ActionRequest, store: &str) -> String {
    let quantity = request
        .body
        .as_ref()
        .map_or(1, |body| body.content.quantity as usize);
    match request.kind {
        RequestKind::Purchase => {
            format!(
                "Comprar {} em {store}",
                count(quantity, "unidade", "unidades")
            )
        }
        RequestKind::Ask => format!("Perguntar ao vendedor em {store}"),
        RequestKind::Publish => format!("Publicar 1 anúncio em {store}"),
    }
}

fn who(request: &ActionRequest) -> String {
    match &request.agent_name {
        Some(name) => format!("agente {}", quoted(name)),
        None => "você".to_owned(),
    }
}

/// A form of one button.
fn button_form(shell: &Shell, to: &str, action: &str, label: &str, main: bool) -> Html {
    html! {
        form method="post" action=(to) {
            input type="hidden" name="_csrf" value=(shell.csrf);
            input type="hidden" name="action" value=(action);
            button.main-button[main].quiet-button[!main] type="submit" { (label) }
        }
    }
}

// ---------------------------------------------------------------------------
// The requests
// ---------------------------------------------------------------------------

pub(crate) async fn list(
    State(engine): State<EngineState>,
    caller: Caller,
    Query(query): Query<SaidQuery>,
) -> Response {
    let visit = match visit(&engine, &caller).await {
        Ok(visit) => visit,
        Err(response) => return response,
    };
    let shell = visit.shell(&engine, &caller).await;
    let (requests, rules) = match (
        engine.my_requests(&visit.me).await,
        engine.my_rules(&visit.me).await,
    ) {
        (Ok(requests), Ok(rules)) => (requests, rules),
        (Err(error), _) | (_, Err(error)) => return failed(&shell, &error),
    };
    let open = |request: &&ActionRequest| {
        request.state.waits()
            || matches!(
                request.state,
                RequestState::Opened | RequestState::Confirmed
            )
    };
    let (yours, past): (Vec<&ActionRequest>, Vec<&ActionRequest>) =
        requests.iter().partition(|request| open(request));
    let body = html! {
        div.page-head { h1 { "Pedidos" } p.tally { (count(yours.len(), "espera você", "esperam você")) } }
        (tabs("requests"))
        (said(query.said.as_deref()))
        p.muted.intro { "Um agente só pede. Nada acontece em uma loja sem você confirmar aqui, e o pagamento é sempre seu, na loja." }
        @if rules.limits_at(shell.now).is_none() {
            p.notice {
                "Nenhum limite vale agora, então nenhum agente pode pedir nada. "
                a href="/limits" { "Definir limites" }
            }
        }
        @if yours.is_empty() {
            div.nothing { h2 { "Nenhum pedido espera você" } }
        } @else {
            ul.watches { @for request in &yours { (row(&shell, request)) } }
        }
        section.panel.glass {
            @if rules.stopped_at.is_some() {
                h2 { "Tudo está parado" }
                p { "Nenhum agente pode pedir nada até você ligar de novo." }
                form.fields.in-line method="post" action="/ui/requests" {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="resume";
                    (code_field())
                    button.quiet-button type="submit" { "Ligar de novo" }
                }
            } @else {
                h2 { "Parar tudo" }
                p.muted { "Cancela os pedidos que esperam e recusa os próximos, de todos os agentes. Para ligar de novo é preciso o seu código." }
                (button_form(&shell, "/ui/requests", "stop", "Parar tudo", false))
            }
        }
        @if !past.is_empty() {
            section.block {
                h2 { "Anteriores" }
                ul.watches { @for request in &past { (row(&shell, request)) } }
            }
        }
    };
    html_response(
        StatusCode::OK,
        layout(&frame("Pedidos", "requests"), &shell, body),
    )
}

fn row(shell: &Shell, request: &ActionRequest) -> Html {
    let (tone, state) = state_words(request);
    let store = shell.store(&request.source_id);
    html! {
        li.watch.glass {
            i.dot data-tone=(tone) {}
            div.watch-what {
                a href=(format!("/requests/{}", request.id)) { (sentence(request, &store)) " · " span.whole { (money(&request.total)) } }
                @if let Some(body) = &request.body { p { (quoted(&body.content.title)) } }
                p { b { (state) } @if request.state.waits() { ", vence " (until(shell.now, request.expires_at)) } }
                p.muted { "Pedido por " (who(request)) ", " (ago(shell.now, request.created_at)) }
            }
        }
    }
}

pub(crate) async fn act_on_all(
    State(engine): State<EngineState>,
    caller: Caller,
    body: Bytes,
) -> Response {
    let (visit, form) = match sent(&engine, &caller, &body).await {
        Ok(sent) => sent,
        Err(response) => return response,
    };
    let done = match form.get("action") {
        Some("stop") => engine.stop_requests(&visit.me).await.map(|_| "parado"),
        Some("resume") => engine
            .resume_requests(&visit.me, form.get("code").unwrap_or(""))
            .await
            .map(|problem| problem.map_or("ligado", code_word)),
        _ => return redirect("/requests"),
    };
    match done {
        Ok(word) => redirect(&format!("/requests?said={word}")),
        Err(error) => failed(&visit.shell(&engine, &caller).await, &error),
    }
}

pub(crate) async fn one(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(query): Query<SaidQuery>,
) -> Response {
    // Opening it asks the store again: only for who really opened it.
    if caller.is_ahead() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let visit = match visit(&engine, &caller).await {
        Ok(visit) => visit,
        Err(response) => return response,
    };
    let Ok(id) = RequestId::parse(&id) else {
        return not_found_page("Pedido não encontrado.");
    };
    let page = engine.open_request(&visit.me, &id).await;
    let shell = visit.shell(&engine, &caller).await;
    let page = match page {
        Ok(page) => page,
        Err(error) => return failed(&shell, &error),
    };
    let searches = match &page.request.listing_id {
        Some(listing) => engine
            .get_listing(&visit.principal, listing)
            .await
            .is_ok_and(|detail| only_searches(&detail.card)),
        None => false,
    };
    let title = sentence(&page.request, &shell.store(&page.request.source_id));
    let body = html! {
        nav.crumbs { a.text-link href="/requests" { (icon("back")) "Pedidos" } }
        (said(query.said.as_deref()))
        section.panel.glass.terms.request { (request_page(&shell, &visit.me, &page, &title, searches)) }
    };
    html_response(
        StatusCode::OK,
        layout(&frame(&title, "requests"), &shell, body),
    )
}

/// In a fixed order: what, where and in whose name, for how much, the words
/// that would leave, the limits, what can be undone, who asked and what they
/// had read.
fn request_page(
    shell: &Shell,
    me: &PersonAtPage,
    page: &RequestPage,
    title: &str,
    searches: bool,
) -> Html {
    let request = &page.request;
    let (_, state) = state_words(request);
    html! {
        h1 { (title) }
        p { b { (state) } @if request.state.waits() { ", vence " (until(shell.now, request.expires_at)) } }
        @match &request.body {
            None => {
                p { "Valor: " (money(&request.total)) }
                p.muted { "O conteúdo deste pedido passou do prazo de guarda e foi apagado. A linha dele continua no histórico." }
            }
            Some(body) => {
                (difference(page, body))
                (facts(shell, me, request, body, page.now.as_ref()))
                @if let Some(text) = &body.content.text {
                    @if request.kind == RequestKind::Ask {
                        h2 { "A pergunta para o vendedor" }
                        div.copyable {
                            label for="question-text" { "Texto para copiar" }
                            textarea id="question-text" readonly rows="3" { (text) }
                            button.quiet-button type="button" data-copy="question-text" { "Copiar" }
                        }
                        p.muted { "Copie o texto, abra o anúncio na loja e envie a pergunta por lá. Nada é enviado daqui." }
                        @if let Some(url) = &body.content.url {
                            a.main-button href=(url.as_str()) rel="noopener noreferrer nofollow" target="_blank" {
                                "Abrir o anúncio" (icon("open"))
                            }
                        } @else if let Some(id) = &request.listing_id {
                            a.main-button href=(format!("/listings/{id}")) { "Abrir o anúncio" (icon("open")) }
                        }
                    } @else {
                        h2 { "O texto que será publicado" }
                        p.description { (text) }
                    }
                }
                (answer(shell, page, &body.content, searches))
                (origin(shell, request, body))
            }
        }
    }
}

fn change_words(change: Change, before: &RequestContent, now: &RequestContent) -> String {
    let seller = |content: &RequestContent| {
        content
            .seller
            .as_ref()
            .and_then(|seller| seller.name.as_deref())
            .map_or_else(|| "não informado".to_owned(), quoted)
    };
    match change {
        Change::Title => format!(
            "O título era {} e agora é {}.",
            quoted(&before.title),
            quoted(&now.title)
        ),
        Change::Price => format!(
            "O preço era {} e agora é {}.",
            money(&before.unit_price),
            money(&now.unit_price)
        ),
        Change::Seller => format!(
            "O vendedor era {} e agora é {}.",
            seller(before),
            seller(now)
        ),
        Change::Condition => format!(
            "A condição era {} e agora é {}.",
            condition_name(before.condition.as_str()),
            condition_name(now.condition.as_str())
        ),
        Change::PriceKind => "A forma de pagamento do preço mudou.".to_owned(),
        Change::Variant => "O anúncio agora é de outra variação.".to_owned(),
        Change::Availability => format!(
            "A disponibilidade agora é: {}.",
            availability_name(now.availability.as_str())
        ),
    }
}

fn difference(page: &RequestPage, body: &RequestBody) -> Html {
    let Some(before) = body.before.as_ref().filter(|_| !page.changes.is_empty()) else {
        return html! {};
    };
    html! {
        div.notice role="alert" {
            p { b { "O anúncio mudou depois do pedido." } }
            ul { @for change in &page.changes { li { (change_words(*change, before, &body.content)) } } }
        }
    }
}

fn facts(
    shell: &Shell,
    me: &PersonAtPage,
    request: &ActionRequest,
    body: &RequestBody,
    now: Option<&RequestContent>,
) -> Html {
    let content = &body.content;
    let seller = content
        .seller
        .as_ref()
        .and_then(|seller| seller.name.as_deref().or(seller.public_id.as_deref()));
    let cheaper = now.filter(|now| {
        now.unit_price.minor_units() < content.unit_price.minor_units() && !now.is_gone()
    });
    // It is not in the total nor in the yes, so the page says the one of now.
    let shipping = now
        .and_then(|now| now.shipping.as_ref())
        .or(content.shipping.as_ref());
    let note = match content.price_kind {
        shopper_domain::PriceKind::Pix => Some("no Pix"),
        shopper_domain::PriceKind::Card => Some("no cartão"),
        shopper_domain::PriceKind::Coupon => Some("com cupom"),
        _ => None,
    };
    html! {
        p.in-name { "Em nome de " b { (me.name()) } }
        dl.stated {
            div { dt { "Loja" } dd { (content.store_name) } }
            div { dt { "Anúncio" } dd {
                @match &request.listing_id {
                    Some(id) => a href=(format!("/listings/{id}")) { (quoted(&content.title)) },
                    None => (quoted(&content.title)),
                }
            } }
            @if request.kind == RequestKind::Purchase {
                div { dt { "Vendedor" } dd.quiet[seller.is_none()] { (seller.map_or_else(|| "Não informado pela loja".to_owned(), quoted)) } }
            }
            div { dt { "Condição" } dd { (condition_name(content.condition.as_str())) } }
            @if let Some(variant) = &content.variant { div { dt { "Variação" } dd { (quoted(variant)) } } }
            @if request.kind != RequestKind::Ask {
                div { dt { "Preço" } dd { (money(&content.unit_price)) @if let Some(note) = note { " " (note) } } }
                div { dt { "Quantidade" } dd { (content.quantity) } }
                @if request.kind == RequestKind::Purchase {
                    div { dt { "Frete" } dd.quiet[shipping.is_none()] {
                        (shipping.map_or_else(|| "Não informado pela loja".to_owned(), |shipping| quoted(&shipping.label)))
                    } }
                }
                div { dt { "Total" } dd { b { (money(&request.total)) } @if request.kind == RequestKind::Purchase { ", sem o frete" } } }
            }
        }
        @if let Some(now) = cheaper { p.notice data-good="true" { "O preço baixou para " (money(&now.unit_price)) " desde o pedido." } }
        @if request.kind == RequestKind::Purchase && request.state.waits() {
            @match now {
                Some(now) => p.muted { "Preço conferido na loja " (ago(shell.now, now.read_at)) "." },
                None => p.problem { "Preço de " (local_time(Some(content.read_at))) ". Não deu para conferir agora: confira na loja antes de pagar." },
            }
        }
    }
}

fn limit_words(limit: Limit) -> &'static str {
    match limit {
        Limit::NotSet => "Nenhum limite vale agora.",
        Limit::PerPurchase => "Não cabe no seu limite por compra.",
        Limit::PerMonth => "Não cabe no que resta do seu limite do mês.",
        Limit::Store => "Esta loja não está nos seus limites.",
        Limit::Seller => "Você recusa este vendedor.",
        Limit::Waiting => "Já há pedidos demais esperando.",
        Limit::PerDay => "Cada agente pode fazer até cinco pedidos por dia.",
    }
}

/// The limits, what can be undone and the buttons of this state.
fn answer(shell: &Shell, page: &RequestPage, content: &RequestContent, searches: bool) -> Html {
    let request = &page.request;
    let to = format!("/ui/requests/{}", request.id);
    match request.state {
        RequestState::Waiting | RequestState::Changed => html! {
            @if page.stopped { p.problem { "Tudo está parado: nada pode ser confirmado." } }
            @else if content.is_gone() { p.problem { "A loja diz que não está mais à venda: " (availability_name(content.availability.as_str())) "." } }
            @else if let Some(limit) = page.limit { p.problem { (limit_words(limit)) " " a href="/limits" { "Ver limites" } } }
            @else {
                p { "Cabe nos seus limites." }
                @if request.kind.acts_by_itself() { p.muted { "Depois do sim você tem 1 minuto para cancelar." } }
                @else if request.kind == RequestKind::Ask {
                    p.muted { "Nada é enviado daqui: copie a pergunta, abra o anúncio e envie você na loja." }
                }
                @else { p.muted { "Confirmar mostra o link do anúncio. Nada é comprado aqui: só há compra se você pagar na loja." } }
                form.fields method="post" action=(to) {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="confirm";
                    input type="hidden" name="digest" value=(request.digest);
                    input type="hidden" name="at" value=(shell.now.unix_timestamp_nanos() / 1_000_000);
                    @if request.kind.acts_by_itself() {
                        label { span { "Digite o preço do anúncio" } input type="text" name="price" inputmode="decimal" autocomplete="off" required; }
                        (code_field())
                    }
                    button.main-button.after-a-second type="submit" { "Confirmar" }
                }
            }
            (button_form(shell, &to, "refuse", "Recusar", false))
        },
        RequestState::Confirmed => html! {
            p { "Começa " (request.runs_at.map_or_else(|| "em instantes".to_owned(), |at| until(shell.now, at))) "." }
            (button_form(shell, &to, "take_back", "Cancelar", true))
        },
        RequestState::Opened if request.kind == RequestKind::Ask => html! {
            p.muted { "Copie a pergunta, abra o anúncio na loja e envie por lá. Depois diga se enviou." }
            h2 { "Você enviou a pergunta?" }
            div.side-by-side {
                (button_form(shell, &to, "paid", "Enviei", false))
                (button_form(shell, &to, "not_bought", "Não enviei", false))
            }
        },
        RequestState::Opened => html! {
            @if let Some(url) = &content.url {
                a.main-button href=(url.as_str()) rel="noopener noreferrer nofollow" target="_blank" {
                    (if searches { "Procurar na loja para pagar" } else { "Abrir na loja para pagar" }) (icon("open"))
                }
            }
            p.muted {
                "Abre neste aparelho, com a conta que estiver nele. Confira o endereço e o valor na tela de pagamento: o combinado foi "
                (money(&request.total)) ", sem o frete."
            }
            h2 { "Você comprou?" }
            div.side-by-side {
                (button_form(shell, &to, "paid", "Paguei", false))
                (button_form(shell, &to, "not_bought", "Não comprei", false))
            }
        },
        RequestState::Done if request.kind == RequestKind::Ask => html! {
            p.muted { "Pergunta enviada por você na loja. Nada mais é feito aqui." }
        },
        RequestState::Undone if request.kind == RequestKind::Ask => html! {
            p.muted { "A pergunta não foi enviada." }
        },
        RequestState::Done if request.kind == RequestKind::Purchase => html! {
            p.muted { "Cancelar ou devolver é com a loja, na sua conta de lá. Nenhum agente pode pedir o mesmo anúncio por 7 dias." }
            (button_form(shell, &to, "again", "Pedir outra vez", false))
        },
        RequestState::Uncertain => html! {
            p.problem { "A loja não respondeu se fez. Isto não será repetido sozinho: confira na loja." }
        },
        _ => html! {},
    }
}

/// Who asked, what they say, and what the tools had given them just before.
fn origin(shell: &Shell, request: &ActionRequest, body: &RequestBody) -> Html {
    html! {
        h2 { "De onde veio" }
        p { "Pedido por " (who(request)) ", " (ago(shell.now, request.created_at)) "." }
        @if let Some(reason) = &body.reason {
            div.said {
                p.muted { "O que o agente disse" }
                p { (reason) }
            }
        }
        @if request.agent_id.is_some() {
            @if body.read_before.is_empty() {
                p.muted { "Não há registro de anúncio ou busca que este agente tenha aberto na meia hora antes de pedir." }
            } @else {
                p.muted { "Os anúncios e as buscas que este agente abriu na meia hora antes de pedir. O texto de um vendedor pode ter pedido isto a ele." }
                ul {
                    @for item in &body.read_before {
                        li {
                            @match item {
                                ReadBefore::Listing { id, title } => a href=(format!("/listings/{id}")) { (quoted(title)) },
                                ReadBefore::Search { query, offers } => {
                                    "Busca " a href=(Ask::new(query).href()) { (quoted(query)) } ", " (count(*offers as usize, "anúncio", "anúncios"))
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(crate) async fn act_on_one(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let (visit, form) = match sent(&engine, &caller, &body).await {
        Ok(sent) => sent,
        Err(response) => return response,
    };
    let Ok(id) = RequestId::parse(&id) else {
        return not_found_page("Pedido não encontrado.");
    };
    let me = &visit.me;
    let ended = |word: &'static str| move |done: bool| if done { word } else { "respondido" };
    let done = match form.get("action") {
        Some("confirm") => engine
            .confirm_request(me, &id, &yes_of(&form))
            .await
            .map(decision_word),
        Some("refuse") => engine.refuse_request(me, &id).await.map(ended("recusado")),
        Some("take_back") => engine.take_back(me, &id).await.map(ended("cancelado")),
        Some("paid") => engine.say_if_paid(me, &id, true).await.map(ended("pago")),
        Some("not_bought") => engine
            .say_if_paid(me, &id, false)
            .await
            .map(ended("nao-comprado")),
        Some("again") => match engine.ask_again(me, &id).await {
            Ok(Asked::Made(request) | Asked::Already(request)) => {
                return redirect(&format!("/requests/{}", request.id))
            }
            Err(error) if error.code() == shopper_domain::ErrorCode::NotFound => Err(error),
            Err(_) => Ok("nao-refeito"),
        },
        _ => return redirect("/requests"),
    };
    match done {
        Ok("") => redirect(&format!("/requests/{id}")),
        Ok(word) => redirect(&format!("/requests/{id}?said={word}")),
        Err(error) => failed(&visit.shell(&engine, &caller).await, &error),
    }
}

fn yes_of(form: &FormData) -> Yes {
    let shown_at = form
        .get("at")
        .and_then(|text| text.parse::<i64>().ok())
        .and_then(|ms| OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok());
    Yes {
        digest: form.get("digest").unwrap_or("").to_owned(),
        shown_at,
        price: parse_brl(form.get("price").unwrap_or("")).ok().flatten(),
        code: form.get("code").unwrap_or("").to_owned(),
    }
}

/// Empty when the page itself shows what became of it.
fn decision_word(decision: Decision) -> &'static str {
    match decision {
        Decision::Opened | Decision::Started => "",
        Decision::Changed => "mudou",
        Decision::Gone => "esgotou",
        Decision::TooSoon => "cedo",
        Decision::WrongPrice => "preco",
        Decision::Code(problem) => code_word(problem),
        Decision::Limit(_) => "limite",
        Decision::Stopped | Decision::NotWaiting => "respondido",
    }
}

// ---------------------------------------------------------------------------
// The limits and the code
// ---------------------------------------------------------------------------

fn code_field() -> Html {
    html! {
        label { span { "Código de confirmação" } input type="password" name="code" autocomplete="off" maxlength="64"; }
    }
}

pub(crate) async fn limits(
    State(engine): State<EngineState>,
    caller: Caller,
    Query(query): Query<SaidQuery>,
) -> Response {
    let visit = match visit(&engine, &caller).await {
        Ok(visit) => visit,
        Err(response) => return response,
    };
    let shell = visit.shell(&engine, &caller).await;
    let (rules, spent, sources) = match (
        engine.my_rules(&visit.me).await,
        engine.spent_this_month(&visit.me).await,
        engine.sources_for(&visit.principal).await,
    ) {
        (Ok(rules), Ok(spent), Ok(sources)) => (rules, spent, sources),
        (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
            return failed(&shell, &error)
        }
    };
    let body = html! {
        div.page-head { h1 { "Limites" } }
        (tabs("limits"))
        (said(query.said.as_deref()))
        (standing(&shell, &rules, spent))
        (limits_form(&shell, &rules, &sources))
        (code_form(&shell, &visit.me, &rules))
    };
    html_response(
        StatusCode::OK,
        layout(&frame("Limites", "limits"), &shell, body),
    )
}

fn standing(shell: &Shell, rules: &RequestRules, spent: i64) -> Html {
    html! {
        section.panel.glass {
            h2 { "O que vale agora" }
            @match rules.limits_at(shell.now) {
                None => p { "Nenhum limite vale agora. Enquanto for assim, nenhum agente pode pedir nada." },
                Some(limits) => {
                    (limits_list(shell, limits))
                    @if let Ok(spent) = Money::new(limits.per_month.currency().clone(), spent.max(0)) {
                        p { "Confirmado neste mês: " b { (money(&spent)) } ". " span.muted { "Conta o que você confirmou aqui, menos o que disse que não comprou. Não vê o que você compra por fora." } }
                    }
                }
            }
            @if let Some((next, from)) = rules.next_at(shell.now) {
                h2 { "O que passa a valer " (until(shell.now, *from)) }
                (limits_list(shell, next))
                p.muted { "Se não foi você, use Parar tudo, em Pedidos, que não pede código. Depois revogue a sessão no paapeOS." }
            }
            p.muted {
                "Cada agente pode fazer até " b { (MAX_REQUESTS_PER_AGENT_DAY) }
                " pedidos por dia, inclusive os cancelados e os recusados. Pedir de novo a mesma coisa não avisa de novo."
            }
        }
    }
}

fn limits_list(shell: &Shell, limits: &Limits) -> Html {
    let stores: Vec<String> = limits.stores.iter().map(|id| shell.store(id)).collect();
    html! {
        dl.stated {
            div { dt { "Por compra, sem o frete" } dd { (money(&limits.per_purchase)) } }
            div { dt { "Por mês" } dd { (money(&limits.per_month)) } }
            div { dt { "Horas" } dd { "Das " (limits.from_hour) "h às " (limits.to_hour) "h" } }
            div { dt { "Lojas" } dd { @if stores.is_empty() { "Nenhuma" } @else { (stores.join(", ")) } } }
            @if !limits.refused_sellers.is_empty() {
                div { dt { "Vendedores recusados" } dd { (limits.refused_sellers.iter().cloned().collect::<Vec<_>>().join(", ")) } }
            }
        }
    }
}

fn plain_amount(value: &Money) -> String {
    money(value).trim_start_matches("R$ ").to_owned()
}

fn limits_form(shell: &Shell, rules: &RequestRules, sources: &[SourceView]) -> Html {
    // What was asked for last is what the person goes on from.
    let known = rules
        .next_at(shell.now)
        .map(|(next, _)| next)
        .or_else(|| rules.limits_at(shell.now));
    let chosen = |id: &SourceId| known.is_some_and(|limits| limits.stores.contains(id));
    let (from, to, offset) = known.map_or((8, 22, -3), |limits| {
        (limits.from_hour, limits.to_hour, limits.utc_offset_hours)
    });
    html! {
        section.panel.glass {
            h2 { "Mudar os limites" }
            p.muted { "Ficar mais restrito vale na hora. Ficar mais amplo pede o seu código e vale depois de 1 hora." }
            form.fields method="post" action="/ui/limits" {
                input type="hidden" name="_csrf" value=(shell.csrf);
                input type="hidden" name="action" value="limits";
                div.fields.in-line {
                    label { span { "Por compra, sem o frete (R$)" } input type="text" name="per_purchase" inputmode="decimal" required placeholder="300,00" value=[known.map(|l| plain_amount(&l.per_purchase))]; }
                    label { span { "Por mês (R$)" } input type="text" name="per_month" inputmode="decimal" required placeholder="1.000,00" value=[known.map(|l| plain_amount(&l.per_month))]; }
                    label { span { "Pedidos a partir das" } select name="from_hour" { @for hour in 0..24_u8 { option value=(hour) selected[hour == from] { (hour) "h" } } } }
                    label { span { "Até as" } select name="to_hour" { @for hour in 1..25_u8 { option value=(hour) selected[hour == to] { (hour) "h" } } } }
                    label { span { "Horário de" } select name="utc_offset" {
                        @for (hours, name) in [(-2_i8, "Fernando de Noronha"), (-3, "Brasília"), (-4, "Manaus"), (-5, "Rio Branco"), (0, "UTC")] {
                            option value=(hours) selected[hours == offset] { (name) }
                        }
                    } }
                }
                fieldset.choices {
                    legend { "Lojas em que podem pedir uma compra" }
                    @for view in sources.iter().filter(|view| view.enabled || chosen(&view.descriptor.id)) {
                        label.check { input type="checkbox" name="store" value=(view.descriptor.id) checked[chosen(&view.descriptor.id)]; span { (view.descriptor.name) } }
                    }
                }
                label { span { "Vendedores recusados, um por linha" }
                    textarea name="refused" rows="3" { @if let Some(limits) = known { @for seller in &limits.refused_sellers { (seller) "\n" } } }
                }
                (code_field())
                button.main-button.own-width type="submit" { "Guardar limites" }
            }
            form.fields method="post" action="/ui/limits" {
                input type="hidden" name="_csrf" value=(shell.csrf);
                input type="hidden" name="action" value="values";
                label.check { input type="checkbox" name="hide" value="yes" checked[rules.hide_values]; span { "Não mostrar os valores aos agentes: eles sabem só se um pedido cabe ou não" } }
                button.quiet-button.own-width type="submit" { "Guardar" }
            }
        }
    }
}

fn code_form(shell: &Shell, me: &PersonAtPage, rules: &RequestRules) -> Html {
    html! {
        section.panel.glass #codigo {
            h2 { "Código de confirmação" }
            p.muted {
                "É só do PaapeShopper e prova que é você. É pedido para ampliar limites, criar o token de um agente e ligar os pedidos de novo. "
                "Nunca o dê a um agente. Depois de cinco erros ele fecha por 1 hora."
            }
            form.fields.in-line method="post" action="/ui/limits" {
                input type="hidden" name="_csrf" value=(shell.csrf);
                input type="hidden" name="action" value="code";
                @if rules.code.is_some() {
                    label { span { "Código de agora" } input type="password" name="old" autocomplete="off" maxlength="64" required; }
                }
                label { span { "Código novo, de 6 a 64 caracteres" } input type="password" name="new" autocomplete="new-password" minlength="6" maxlength="64" required; }
                button.quiet-button type="submit" { @if rules.code.is_some() { "Trocar" } @else { "Escolher" } }
            }
            @if rules.code.is_some() {
                p.muted { "Esqueceu? Só no servidor: " code { "paapeshopperd code remove --person " (me.id()) } }
            }
        }
    }
}

/// The limits as they came from the form.
fn limits_of(form: &FormData) -> Option<Limits> {
    let amount = |name: &str| parse_brl(form.get(name).unwrap_or("")).ok().flatten();
    let limits = Limits {
        per_purchase: amount("per_purchase")?,
        per_month: amount("per_month")?,
        stores: form
            .all("store")
            .iter()
            .map(|id| SourceId::parse(id).ok())
            .collect::<Option<BTreeSet<_>>>()?,
        from_hour: form.get("from_hour")?.parse().ok()?,
        to_hour: form.get("to_hour")?.parse().ok()?,
        utc_offset_hours: form.get("utc_offset")?.parse().ok()?,
        refused_sellers: form
            .get("refused")
            .unwrap_or("")
            .lines()
            .map(|line| line.trim().to_owned())
            .filter(|line| !line.is_empty())
            .collect(),
    };
    limits.check().ok().map(|()| limits)
}

pub(crate) async fn change_limits(
    State(engine): State<EngineState>,
    caller: Caller,
    body: Bytes,
) -> Response {
    let (visit, form) = match sent(&engine, &caller, &body).await {
        Ok(sent) => sent,
        Err(response) => return response,
    };
    let me = &visit.me;
    let done = match form.get("action") {
        Some("limits") => match limits_of(&form) {
            None => Ok("dados"),
            Some(limits) => engine
                .set_limits(me, limits, form.get("code").unwrap_or(""))
                .await
                .map(|set| match set {
                    LimitsSet::Now => "limites",
                    LimitsSet::From(_) => "limites-depois",
                    LimitsSet::Code(problem) => code_word(problem),
                }),
        },
        Some("values") => engine
            .hide_limits(me, form.get("hide") == Some("yes"))
            .await
            .map(|()| "valores"),
        Some("code") => engine
            .set_code(
                me,
                form.get("old").unwrap_or(""),
                form.get("new").unwrap_or(""),
            )
            .await
            .map(|problem| problem.map_or("codigo-novo", code_word)),
        _ => return redirect("/limits"),
    };
    match done {
        Ok(word) => redirect(&format!("/limits?said={word}")),
        Err(error) => failed(&visit.shell(&engine, &caller).await, &error),
    }
}

// ---------------------------------------------------------------------------
// The agents
// ---------------------------------------------------------------------------

/// What came of making a token, shown on the answer itself: the token is
/// never in an address.
struct Made {
    record: TokenRecord,
    token: String,
}

pub(crate) async fn agents(
    State(engine): State<EngineState>,
    caller: Caller,
    Query(query): Query<SaidQuery>,
) -> Response {
    let visit = match visit(&engine, &caller).await {
        Ok(visit) => visit,
        Err(response) => return response,
    };
    agents_page(&engine, &caller, &visit, query.said.as_deref(), None).await
}

async fn agents_page(
    engine: &Arc<Engine>,
    caller: &Caller,
    visit: &Visit,
    word: Option<&str>,
    made: Option<Made>,
) -> Response {
    let shell = visit.shell(engine, caller).await;
    let tokens = match engine.list_tokens(visit.me.id()).await {
        Ok(tokens) => tokens,
        Err(error) => return failed(&shell, &error),
    };
    let working = |token: &&TokenRecord| token.is_valid_at(shell.now);
    let (agents, personal): (Vec<&TokenRecord>, Vec<&TokenRecord>) = tokens
        .iter()
        .filter(working)
        .partition(|token| token.kind == TokenKind::Agent);
    let body = html! {
        div.page-head { h1 { "Agentes" } p.tally { (count(agents.len(), "agente", "agentes")) } }
        (tabs("agents"))
        (said(word))
        @if let Some(made) = &made {
            section.panel.glass {
                h2 { "Token de " (quoted(&made.record.label)) }
                p { "Copie agora: ele aparece uma vez só." }
                p { code { (made.token) } }
                p.muted { "O agente o usa no endereço " code { "/mcp" } " deste servidor. Ele não abre estas páginas e vence sozinho." }
            }
        }
        @if agents.is_empty() {
            p.muted { "Nenhum agente tem acesso." }
        } @else {
            ul.watches { @for token in &agents { (agent_row(&shell, token)) } }
        }
        section.panel.glass {
            h2 { "Dar acesso a um agente" }
            p { "Um token para cada agente, para o histórico dizer qual pediu o quê. Vale 90 dias." }
            p.muted {
                "O que um agente lê aqui vai para o provedor de IA dele. O texto de um anúncio pode tentar mandar nele: o PaapeShopper não vê as outras ferramentas que o agente tem, "
                "como navegador, mensagens e arquivos."
            }
            form.fields method="post" action="/ui/agents" {
                input type="hidden" name="_csrf" value=(shell.csrf);
                input type="hidden" name="action" value="create";
                label { span { "Nome do agente" } input type="text" name="label" maxlength="80" required autocomplete="off"; }
                label { span { "O que ele pode" } select name="profile" {
                    option value="reader" { "Leitor: lojas, anúncios e monitores" }
                    option value="assistant" { "Assistente: também favoritos, histórico, rascunhos de venda e pedir compras e perguntas a você" }
                } }
                (code_field())
                button.main-button.own-width type="submit" { "Criar token" }
            }
        }
        @if !personal.is_empty() {
            section.panel.glass {
                h2 { "Tokens pessoais" }
                p { "Um token pessoal abre as páginas da loja, menos estas. Se algum está com um agente, crie aqui um token de agente e revogue o antigo no servidor, com " code { "paapeshopperd token revoke" } "." }
                ul.watches {
                    @for token in &personal {
                        li.watch.glass { i.dot data-tone="off" {} div.watch-what { p { b { (quoted(&token.label)) } } (last_use(&shell, token)) } }
                    }
                }
            }
        }
    };
    html_response(
        StatusCode::OK,
        layout(&frame("Agentes", "agents"), &shell, body),
    )
}

fn last_use(shell: &Shell, token: &TokenRecord) -> Html {
    html! {
        p.muted {
            @match token.last_used_at { Some(at) => { "Usado " (ago(shell.now, at)) }, None => { "Ainda não usado" } }
            @if let Some(end) = token.expires_at { ", vence " (until(shell.now, end)) }
        }
    }
}

fn agent_row(shell: &Shell, token: &TokenRecord) -> Html {
    let may: Vec<&str> = [
        (Scope::BuyRequest, "pede compras a você"),
        (Scope::AskRequest, "pede perguntas ao vendedor"),
        (Scope::DraftsWrite, "prepara rascunhos de venda"),
    ]
    .into_iter()
    .filter(|(scope, _)| token.scopes.contains(scope))
    .map(|(_, words)| words)
    .collect();
    html! {
        li.watch.glass {
            i.dot data-tone="good" {}
            div.watch-what {
                p { b { (quoted(&token.label)) } " · " @if may.is_empty() { "só lê e monitora" } @else { (may.join(" e ")) } }
                (last_use(shell, token))
            }
            div.watch-acts {
                form method="post" action="/ui/agents" {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="revoke";
                    input type="hidden" name="id" value=(token.id);
                    button.quiet-button type="submit" { "Revogar" }
                }
            }
        }
    }
}

pub(crate) async fn change_agents(
    State(engine): State<EngineState>,
    caller: Caller,
    body: Bytes,
) -> Response {
    let (visit, form) = match sent(&engine, &caller, &body).await {
        Ok(sent) => sent,
        Err(response) => return response,
    };
    match form.get("action") {
        Some("create") => {
            let mut scopes = READER.to_vec();
            if form.get("profile") == Some("assistant") {
                scopes.extend(ASSISTANT);
            }
            let label = form.get("label").unwrap_or("");
            let code = form.get("code").unwrap_or("");
            match engine.make_agent(&visit.me, label, scopes, code).await {
                Ok(Ok((record, token))) => {
                    let made = Made { record, token };
                    agents_page(&engine, &caller, &visit, None, Some(made)).await
                }
                Ok(Err(CodeProblem::NotSet)) => redirect("/limits?said=sem-codigo#codigo"),
                Ok(Err(problem)) => redirect(&format!("/agents?said={}", code_word(problem))),
                Err(_) => redirect("/agents?said=dados"),
            }
        }
        Some("revoke") => {
            let id = form.get("id").and_then(|id| TokenId::parse(id).ok());
            let revoked = match &id {
                Some(id) => engine.revoke_agent(&visit.me, id).await,
                None => Ok(false),
            };
            match revoked {
                Ok(true) => redirect("/agents?said=revogado"),
                Ok(false) => redirect("/agents"),
                Err(error) => failed(&visit.shell(&engine, &caller).await, &error),
            }
        }
        _ => redirect("/agents"),
    }
}

// ---------------------------------------------------------------------------
// The history
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub(crate) struct HistoryQuery {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    agent: String,
}

impl HistoryQuery {
    fn read(&self, limit: u16) -> ActivityQuery {
        ActivityQuery {
            kind: Some(self.kind.clone()).filter(|kind| ACTIVITY_KINDS.contains(&kind.as_str())),
            source_id: SourceId::parse(&self.source).ok(),
            agent: Some(self.agent.clone()).filter(|agent| !agent.is_empty()),
            from: None,
            limit,
        }
    }

    fn address(&self, path: &str) -> String {
        let fields = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("kind", &self.kind)
            .append_pair("source", &self.source)
            .append_pair("agent", &self.agent)
            .finish();
        format!("{path}?{fields}")
    }
}

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "request" => "Pedidos",
        "draft" => "Rascunhos de venda",
        "limits" => "Limites e código",
        "agent" => "Agentes",
        "account" => "Contas nas lojas",
        "device" => "Aparelhos",
        "source" => "Lojas",
        "seller" => "Vendedores apagados",
        _ => "Outros",
    }
}

fn operation_name(operation: &str) -> &str {
    match operation {
        "request.create" => "Pedido criado",
        "request.change" => "Anúncio do pedido mudou",
        "request.confirm" => "Pedido confirmado",
        "request.refuse" => "Pedido recusado",
        "request.expire" => "Pedido venceu",
        "request.cancel" => "Pedido cancelado",
        "request.run" => "Pedido em andamento",
        "request.end" => "Pedido terminou",
        "request.paid" => "Compra paga na loja",
        "request.not_bought" => "Não comprado",
        "request.sent" => "Pergunta enviada",
        "request.not_sent" => "Pergunta não enviada",
        "request.done" => "Feito",
        "request.not_done" => "Não feito",
        "request.stop" => "Tudo parado",
        "request.resume" => "Pedidos ligados de novo",
        "draft.create" => "Rascunho criado",
        "draft.photo" => "Foto guardada no rascunho",
        "draft.delete" => "Rascunho apagado",
        "limits.change" => "Limites mais restritos",
        "limits.widen" => "Limites ampliados",
        "limits.values" => "Valores mostrados aos agentes",
        "limits.code" => "Código de confirmação",
        "agent.create" => "Token de agente criado",
        "agent.revoke" => "Token de agente revogado",
        "account.connect" => "Conta conectada",
        "account.use" => "Conta usada ou lida",
        "account.revoke" => "Conta removida",
        "account.reauth_required" => "Conta pediu para entrar de novo",
        "device.allow" => "Loja ligada no aparelho",
        "device.withdraw" => "Loja desligada no aparelho",
        "device.resume" => "Loja retomada no aparelho",
        "source.enable" => "Loja ligada",
        "source.disable" => "Loja desligada",
        "source.app_set" => "Aplicativo da loja guardado",
        "seller.erase" => "Vendedor apagado",
        other => other,
    }
}

fn result_name(result: &str) -> &str {
    match result {
        "ok" => "Feito",
        "waiting" => "Espera a pessoa",
        "changed" => "Espera a pessoa",
        "opened" => "Aberto na loja",
        "confirmed" => "Confirmado",
        "running" => "Em andamento",
        "done" => "Feito",
        "undone" => "Não comprado",
        "sent" => "Pergunta enviada",
        "not_sent" => "Pergunta não enviada",
        "refused" => "Recusado",
        "expired" => "Venceu",
        "cancelled" => "Cancelado",
        "failed" => "Falhou",
        "uncertain" => "Não se sabe se foi feito",
        "stopped" => "Parado",
        "in_one_hour" => "Vale depois de 1 hora",
        "hidden" => "Escondidos",
        "shown" => "Mostrados",
        "chosen" => "Escolhido",
        "removed_on_the_server" => "Retirado no servidor",
        "closed_for_an_hour" => "Fechado por 1 hora",
        other => other,
    }
}

pub(crate) async fn history(
    State(engine): State<EngineState>,
    caller: Caller,
    Query(query): Query<HistoryQuery>,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    if !principal.has(Scope::HistoryRead) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    let everything = HistoryQuery::default().read(1000);
    let (facts, all) = match (
        engine.list_activity(&principal, &query.read(200)).await,
        engine.list_activity(&principal, &everything).await,
    ) {
        (Ok(facts), Ok(all)) => (facts, all),
        (Err(error), _) | (_, Err(error)) => return failed(&shell, &error),
    };
    let agents: BTreeSet<&String> = all.iter().filter_map(|fact| fact.agent.as_ref()).collect();
    let stores: BTreeSet<&SourceId> = all
        .iter()
        .filter_map(|fact| fact.source_id.as_ref())
        .collect();
    let body = html! {
        div.page-head { h1 { "Histórico" } p.tally { (count(facts.len(), "registro", "registros")) } }
        @if caller.vouched.is_some() { (tabs("history")) }
        section.panel.glass {
            form.fields.in-line method="get" action="/history" {
                label { span { "Assunto" } select name="kind" {
                    option value="" { "Todos" }
                    @for kind in ACTIVITY_KINDS { option value=(kind) selected[query.kind == kind] { (kind_name(kind)) } }
                } }
                label { span { "Loja" } select name="source" {
                    option value="" { "Todas" }
                    @for id in &stores { option value=(id) selected[query.source == id.as_str()] { (shell.store(id)) } }
                } }
                label { span { "Agente" } select name="agent" {
                    option value="" { "Você e todos os agentes" }
                    @for agent in &agents { option value=(agent) selected[&query.agent == *agent] { (agent) } }
                } }
                button.quiet-button type="submit" { "Filtrar" }
            }
            p.muted { "Cada registro fica 180 dias. Aqui não entram senha, endereço, preço nem texto de vendedor. " a href=(query.address("/history/export")) { "Baixar em JSON" } @if caller.vouched.is_some() { " · " a href="/requests/export" { "Baixar tudo que é seu" } } }
            @if facts.is_empty() { p { "Nenhum registro." } }
            @else { (facts_table(&shell, &facts)) }
        }
    };
    html_response(
        StatusCode::OK,
        layout(&frame("Histórico", "history"), &shell, body),
    )
}

fn facts_table(shell: &Shell, facts: &[AuditEntry]) -> Html {
    html! {
        div.scroll { table.data.history {
            thead { tr { th { "Quando" } th { "O quê" } th { "Quem" } th { "Loja" } th { "Resultado" } } }
            tbody {
                @for fact in facts {
                    @let request = fact.target.as_deref().filter(|id| RequestId::parse(id).is_ok());
                    tr {
                        td data-label="Quando" { (local_time(Some(fact.created_at))) }
                        td data-label="O quê" {
                            @match request {
                                Some(id) => a href=(format!("/requests/{id}")) { (operation_name(&fact.operation)) },
                                None => (operation_name(&fact.operation)),
                            }
                            @if let (Doer::Person, Some(agent)) = (doer(fact), &fact.agent) { ": " (quoted(agent)) }
                        }
                        td data-label="Quem" { @match doer(fact) { Doer::Agent(agent) => { "Agente " (quoted(agent)) }, Doer::Person => "Você", Doer::Itself => "PaapeShopper" } }
                        td data-label="Loja" { @match &fact.source_id { Some(id) => (shell.store(id)), None => "—" } }
                        td data-label="Resultado" { (result_name(&fact.result)) }
                    }
                }
            }
        } }
    }
}

pub(crate) async fn export_history(
    State(engine): State<EngineState>,
    caller: Caller,
    Query(query): Query<HistoryQuery>,
) -> Response {
    let Some((principal, _)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let Ok(facts) = engine.list_activity(&principal, &query.read(1000)).await else {
        return StatusCode::FORBIDDEN.into_response();
    };
    download(
        &facts,
        "attachment; filename=\"paapeshopper-historico.json\"",
    )
}

/// Everything the shop keeps of the person who opened the page.
pub(crate) async fn export_mine(State(engine): State<EngineState>, caller: Caller) -> Response {
    let visit = match visit(&engine, &caller).await {
        Ok(visit) => visit,
        Err(response) => return response,
    };
    match engine.export_mine(&visit.me).await {
        Ok(all) => download(&all, "attachment; filename=\"paapeshopper.json\""),
        Err(error) => failed(&visit.shell(&engine, &caller).await, &error),
    }
}

fn download(value: &impl serde::Serialize, name: &'static str) -> Response {
    let Ok(text) = serde_json::to_string_pretty(value) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    (
        [
            (
                CONTENT_TYPE,
                HeaderValue::from_static("application/json; charset=utf-8"),
            ),
            (CONTENT_DISPOSITION, HeaderValue::from_static(name)),
        ],
        text,
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Erasing who asked
// ---------------------------------------------------------------------------

/// On the administration page: a seller asked not to be kept here.
pub(crate) fn erase_form(shell: &Shell) -> Html {
    html! {
        h2 { "Apagar um vendedor" }
        p.muted {
            "Tira o nome dele dos anúncios e pedidos de todas as pessoas deste servidor, e de novo se uma loja ou uma cópia de segurança o trouxer de volta. "
            "O título e a descrição dos anúncios não são mudados."
        }
        form.fields.in-line method="post" action="/ui/sellers/erase" {
            input type="hidden" name="_csrf" value=(shell.csrf);
            label { span { "Nome, como aparece na loja" } input type="text" name="name" maxlength="120" required autocomplete="off"; }
            button.quiet-button type="submit" { "Apagar" }
        }
    }
}

pub(crate) async fn erase_seller(
    State(engine): State<EngineState>,
    caller: Caller,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form)
        || !principal.has(Scope::AdminSources)
        || caller.asker() == Asker::Program
    {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    let name = form.get("name").unwrap_or("");
    let message = match engine.erase_seller(&principal, name).await {
        Ok(0) => {
            "Nenhum anúncio ou pedido tem este vendedor. Se ele aparecer, será apagado.".to_owned()
        }
        Ok(n) => format!(
            "O vendedor foi apagado de {}.",
            count(n as usize, "registro", "registros")
        ),
        Err(_) => "Nada foi apagado. Escreva o nome como aparece na loja.".to_owned(),
    };
    html_response(StatusCode::OK, pages::message_page(&shell, &message))
}
