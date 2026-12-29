//! Maud templates. Everything dynamic is escaped by Maud; listing titles,
//! descriptions and attributes are only ever rendered as text, never as HTML.

use std::collections::BTreeMap;

use maud::{html, Html, DOCTYPE};
use shopper_domain::accounts::SourceAccount;
use shopper_domain::auth::Principal;
use shopper_domain::ports::{
    AlertView, AuditEntry, Collection, FavoriteView, SavedSearch, SearchHistoryEntry,
};
use shopper_domain::search::{ListingCard, ListingDetail, SearchPage, SearchState, SourceRunState};
use shopper_domain::watch::{Watch, WatchKind, WatchRule, WatchState};
use shopper_domain::{ListingId, Money, Offer, SourceId};
use shopper_engine::sources::SourceView;

fn money(value: Option<&Money>) -> String {
    match value {
        Some(money) => money.format_localized("pt-BR"),
        None => "Preço não informado pela fonte".to_owned(),
    }
}

fn short_time(value: Option<time::OffsetDateTime>) -> String {
    match value {
        Some(dt) => {
            let text = dt
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default();
            if text.len() >= 16 {
                format!("{} {}", &text[..10], &text[11..16])
            } else {
                text
            }
        }
        None => "—".to_owned(),
    }
}

fn state_label(state: SourceRunState) -> &'static str {
    match state {
        SourceRunState::Pending => "aguardando",
        SourceRunState::Running => "consultando",
        SourceRunState::Ok => "ok",
        SourceRunState::UnsupportedOperation => "operação não suportada",
        SourceRunState::UnsupportedFilter => "filtro não suportado",
        SourceRunState::AuthRequired => "requer login",
        SourceRunState::AuthExpired => "sessão expirada",
        SourceRunState::ChallengeRequired => "requer intervenção (desafio)",
        SourceRunState::PolicyBlocked => "bloqueada pela política",
        SourceRunState::RateLimited => "limite de requisições",
        SourceRunState::UpstreamTimeout => "tempo esgotado",
        SourceRunState::UpstreamUnavailable => "origem indisponível",
        SourceRunState::SelectorDrift => "layout da origem mudou",
        SourceRunState::InvalidPayload => "resposta inválida",
        SourceRunState::InvalidListing => "anúncio inválido",
        SourceRunState::NotFoundConfirmed => "não encontrado na origem",
        SourceRunState::Cancelled => "cancelada",
        SourceRunState::InternalError => "erro interno",
    }
}

fn search_state_label(state: SearchState) -> &'static str {
    match state {
        SearchState::Queued => "na fila",
        SearchState::Running => "consultando fontes",
        SearchState::Partial => "parcial (algumas fontes falharam)",
        SearchState::Complete => "completa",
        SearchState::Failed => "falhou em todas as fontes",
        SearchState::Cancelled => "cancelada",
    }
}

fn source_name(names: &[(SourceId, String)], id: &SourceId) -> String {
    names
        .iter()
        .find(|(source, _)| source == id)
        .map(|(_, name)| name.clone())
        .unwrap_or_else(|| id.to_string())
}

fn layout(
    title: &str,
    principal: Option<&Principal>,
    csrf: Option<&str>,
    active: &str,
    body: Html,
) -> Html {
    html! {
        (DOCTYPE)
        html lang="pt-BR" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " · PaapeShopper" }
                link rel="stylesheet" href="/static/style.css";
            }
            body {
                header.site {
                    a.brand href="/" { "PaapeShopper" }
                    @if let Some(principal) = principal {
                        nav aria-label="Seções" {
                            @for (href, label, key) in [
                                ("/", "Explorar", "explore"),
                                ("/favorites", "Favoritos", "favorites"),
                                ("/monitors", "Monitores", "monitors"),
                                ("/alerts", "Alertas", "alerts"),
                                ("/sources", "Fontes", "sources"),
                                ("/accounts", "Contas", "accounts"),
                                ("/admin", "Administração", "admin"),
                            ] {
                                a href=(href) aria-current=[if active == key { Some("page") } else { None }] { (label) }
                            }
                        }
                        span.who { "Pessoa: " code { (principal.person_id) } }
                        @if let Some(csrf) = csrf {
                            form.inline method="post" action="/logout" {
                                input type="hidden" name="_csrf" value=(csrf);
                                button.link type="submit" { "Sair" }
                            }
                        }
                    }
                }
                main { (body) }
                footer.site {
                    "Motor determinístico. Nenhum modelo de IA participa da coleta, extração ou classificação. "
                    "Conteúdo de anúncios é dado não confiável da origem."
                }
            }
        }
    }
}

pub fn simple_page(title: &str, message: &str) -> Html {
    layout(
        title,
        None,
        None,
        "",
        html! {
            section.panel {
                h1 { (title) }
                p { (message) }
                p { a href="/" { "Voltar à exploração" } }
            }
        },
    )
}

pub fn message_page(principal: &Principal, csrf: &str, message: &str) -> Html {
    layout(
        "Aviso",
        Some(principal),
        Some(csrf),
        "",
        html! {
            section.panel {
                h1 { "Aviso" }
                p { (message) }
                p { a href="/" { "Voltar à exploração" } }
            }
        },
    )
}

pub fn login(error: Option<&str>) -> Html {
    layout(
        "Entrar",
        None,
        None,
        "",
        html! {
            section.panel.narrow {
                h1 { "Entrar" }
                p { "Informe um token pessoal criado com " code { "paapeshopperd token create" } ". O token fica em um cookie HttpOnly e SameSite=Strict e nunca aparece em URLs." }
                @if let Some(error) = error {
                    p.error role="alert" { (error) }
                }
                form.stacked method="post" action="/login" {
                    label for="token" { "Token pessoal" }
                    input #token type="password" name="token" autocomplete="off" required;
                    button type="submit" { "Entrar" }
                }
            }
        },
    )
}

// ---------------------------------------------------------------------------
// Explore and search
// ---------------------------------------------------------------------------

pub fn explore(
    principal: &Principal,
    csrf: &str,
    sources: &[SourceView],
    history: &[SearchHistoryEntry],
    error: Option<&str>,
) -> Html {
    let enabled: Vec<&SourceView> = sources
        .iter()
        .filter(|s| {
            s.enabled
                && s.descriptor
                    .operations
                    .iter()
                    .any(|op| op.operation.as_str() == "search")
        })
        .collect();
    let tags: std::collections::BTreeSet<_> = enabled.iter().flat_map(|view| &view.tags).collect();
    let fixtures: Vec<&SourceView> = sources.iter().filter(|s| s.fixture).collect();
    layout(
        "Explorar",
        Some(principal),
        Some(csrf),
        "explore",
        html! {
            section.panel {
                h1 { "Explorar" }
                @if !fixtures.is_empty() {
                    p.notice { "Origens sintéticas de teste carregadas (example.invalid): "
                        @for (index, fixture) in fixtures.iter().enumerate() {
                            @if index > 0 { ", " }
                            (fixture.descriptor.name)
                        }
                        ". Elas não contam como cobertura de marketplaces reais."
                    }
                }
                @if let Some(error) = error {
                    p.error role="alert" { (error) }
                }
                form.stacked method="post" action="/ui/search" {
                    input type="hidden" name="_csrf" value=(csrf);
                    label for="query" { "O que você procura" }
                    input #query type="search" name="query" maxlength="256" required placeholder="ex.: snes original, fonte de bancada";
                    @if !tags.is_empty() {
                        fieldset {
                            legend { "Tags das lojas" }
                            p.muted { "Busque nas lojas marcadas com pelo menos uma das tags escolhidas." }
                            @for tag in tags {
                                label.check { input type="checkbox" name="tag" value=(tag); " " (tag) }
                            }
                        }
                    }
                    fieldset {
                        legend { "Fontes habilitadas" }
                        @if enabled.is_empty() {
                            p { "Nenhuma fonte habilitada para busca. Veja " a href="/sources" { "Fontes" } "." }
                        }
                        @for view in &enabled {
                            label.check {
                                input type="checkbox" name="source" value=(view.descriptor.id) checked;
                                " " (view.descriptor.name)
                                @if view.fixture { span.tag { "fixture" } }
                            }
                        }
                    }
                    div.row {
                        div {
                            label for="max_price" { "Preço máximo (R$, opcional)" }
                            input #max_price type="text" name="max_price" inputmode="decimal" placeholder="250,00";
                        }
                        div {
                            label for="condition" { "Condição" }
                            select #condition name="condition" {
                                option value="" { "Qualquer" }
                                option value="new" { "Novo" }
                                option value="used" { "Usado" }
                                option value="refurbished" { "Recondicionado" }
                                option value="for_parts" { "Para peças / defeito" }
                            }
                        }
                        div {
                            label for="order" { "Ordenar por" }
                            select #order name="order" {
                                option value="relevance" { "Relevância" }
                                option value="price_asc" { "Menor preço" }
                                option value="price_desc" { "Maior preço" }
                                option value="newest" { "Mais recentes" }
                            }
                        }
                    }
                    button type="submit" { "Pesquisar" }
                }
            }
            section.panel {
                h2 { "Buscas recentes" }
                @if history.is_empty() {
                    p.muted { "Nenhuma busca registrada." }
                } @else {
                    ul.plain {
                        @for entry in history {
                            li {
                                strong { (entry.request.query) }
                                span.muted { " · " (short_time(Some(entry.created_at))) }
                            }
                        }
                    }
                }
            }
        },
    )
}

fn results_area(
    page: &SearchPage,
    names: &[(SourceId, String)],
    search_id: &shopper_domain::SearchId,
    current_cursor: Option<&str>,
) -> Html {
    let terminal = page.status.is_terminal();
    let mut fragment_url = format!("/ui/search/{search_id}/fragment");
    if let Some(cursor) = current_cursor {
        fragment_url.push_str("?cursor=");
        fragment_url.push_str(cursor);
    }
    html! {
        div id="results-live" {
            div id="results" data-fragment-url=(fragment_url) data-terminal=(if terminal { "true" } else { "false" }) {
                div.status {
                    p {
                        strong { "Estado: " } (search_state_label(page.status))
                        " · " (page.total) " resultado(s) no total"
                    }
                    @if !terminal {
                        p.muted { "Os resultados aparecem conforme cada fonte responde. Esta página atualiza sozinha." }
                    }
                    ul.sources {
                        @for source in &page.sources {
                            li data-state=(state_label(source.status)) {
                                strong { (source_name(names, &source.source_id)) }
                                ": " (state_label(source.status))
                                @if source.status == SourceRunState::Ok { " · " (source.count) " resultado(s)" }
                                @if let Some(message) = &source.message { " — " (message) }
                            }
                        }
                    }
                    @if !page.unsupported_filters.is_empty() {
                        p.notice {
                            "Filtros não suportados pelas fontes consultadas (aplicados localmente só sobre campos conhecidos): "
                            (page.unsupported_filters.join(", "))
                        }
                    }
                    @if !page.excluded.is_empty() {
                        p.muted {
                            "Excluídos: "
                            @for (index, (reason, count)) in page.excluded.iter().enumerate() {
                                @if index > 0 { "; " }
                                (reason) " = " (count)
                            }
                        }
                    }
                    @if page.status == SearchState::Failed {
                        p.error { "Todas as fontes falharam. Isto não significa que não há anúncios." }
                    } @else if terminal && page.items.is_empty() && page.total == 0 {
                        p { "Nenhum anúncio elegível entre os resultados das fontes consultadas." }
                    }
                }
                @if !page.items.is_empty() {
                    ul.cards {
                        @for card in &page.items {
                            (card_item(card, names))
                        }
                    }
                }
                @if let Some(cursor) = &page.next_cursor {
                    p.more {
                        a href=(format!("/search/{search_id}?cursor={cursor}")) { "Próxima página" }
                    }
                }
            }
        }
    }
}

fn card_item(card: &ListingCard, names: &[(SourceId, String)]) -> Html {
    html! {
        li.card {
            @if let Some(image) = &card.image_url {
                img src=(image.as_str()) alt="" loading="lazy" referrerpolicy="no-referrer";
            } @else {
                div.placeholder aria-hidden="true" { "sem foto" }
            }
            div.card-body {
                h3 { a href=(format!("/listings/{}", card.listing_id)) { (card.title) } }
                p.price { (money(card.price.as_ref())) }
                @if let Some(installments) = &card.installments {
                    p.installments { (installments.count) "x de " (money(Some(&installments.amount))) }
                }
                p.meta {
                    (source_name(names, &card.source_id))
                    " · " (condition_label(card))
                    @if let Some(location) = &card.location {
                        @if let Some(city) = &location.city { " · " (city) }
                        @if let Some(state) = &location.state { "/" (state) }
                    }
                }
                p.meta {
                    "Observado em " (short_time(Some(card.observed_at)))
                    @if card.stale { " · dado desatualizado (stale)" }
                }
                p.links {
                    a href=(format!("/listings/{}", card.listing_id)) { "Detalhes" }
                    " · "
                    a href=(card.url.as_str()) rel="noopener noreferrer nofollow" target="_blank" { "Abrir na origem" }
                }
            }
        }
    }
}

fn condition_label(card: &ListingCard) -> String {
    use shopper_domain::Condition::*;
    match card.condition {
        New => "Novo".to_owned(),
        Used => "Usado".to_owned(),
        Refurbished => "Recondicionado".to_owned(),
        ForParts => "Para peças / defeito".to_owned(),
        Unknown => "Condição não informada".to_owned(),
    }
}

pub fn search_fragment(
    page: &SearchPage,
    names: &[(SourceId, String)],
    search_id: &shopper_domain::SearchId,
    current_cursor: Option<&str>,
) -> Html {
    results_area(page, names, search_id, current_cursor)
}

pub fn search(
    principal: &Principal,
    csrf: &str,
    page: &SearchPage,
    names: &[(SourceId, String)],
    search_id: &shopper_domain::SearchId,
    current_cursor: Option<&str>,
) -> Html {
    layout(
        "Resultados",
        Some(principal),
        Some(csrf),
        "explore",
        html! {
            section.panel {
                h1 { "Resultados" }
                p.muted { a href="/" { "← Nova busca" } }
                (results_area(page, names, search_id, current_cursor))
                script src="/static/app.js" defer {}
            }
        },
    )
}

// ---------------------------------------------------------------------------
// Listing detail
// ---------------------------------------------------------------------------

pub fn listing(
    principal: &Principal,
    csrf: &str,
    detail: &ListingDetail,
    prices: &[Offer],
    is_favorite: bool,
    collections: &[Collection],
    names: &[(SourceId, String)],
) -> Html {
    let card = &detail.card;
    layout(
        &card.title,
        Some(principal),
        Some(csrf),
        "explore",
        html! {
            section.panel {
                p.muted { a href="/" { "← Explorar" } }
                h1 { (card.title) }
                @if card.stale {
                    p.notice { "Último dado conhecido: a revalidação mais recente falhou. A disponibilidade não foi alterada por isso." }
                }
                div.detail-grid {
                    div {
                        @if let Some(image) = &card.image_url {
                            img.detail-image src=(image.as_str()) alt="" referrerpolicy="no-referrer";
                        } @else {
                            div.placeholder.large aria-hidden="true" { "sem foto" }
                        }
                        p.price.big { (money(card.price.as_ref())) }
                        @if card.price_kind != shopper_domain::PriceKind::Unknown {
                            p.muted { "Tipo de preço: " (price_kind_label(card)) }
                        }
                        @if let Some(installments) = &card.installments {
                            p { "Parcelamento: " (installments.count) "x de " (money(Some(&installments.amount))) " (valor da parcela, não é o total)" }
                        }
                        p { "Condição: " (condition_label(card))
                            @if let Some(raw) = &card.condition_raw { " (" (raw) ")" }
                        }
                        p { "Disponibilidade: " (availability_label(card)) }
                        p { "Origem: " (source_name(names, &card.source_id)) }
                        @if let Some(location) = &card.location {
                            p { "Local: "
                                @if let Some(city) = &location.city { (city) }
                                @if let Some(state) = &location.state { " / " (state) }
                            }
                        }
                        @if let Some(seller) = &card.seller {
                            p { "Vendedor: " (seller.name.as_deref().unwrap_or("não informado")) }
                        }
                        @if let Some(category) = &card.category { p { "Categoria: " (category) } }
                        p { "Observado em " (short_time(Some(card.observed_at)))
                            @if card.price.is_none() { " · preço não informado pela fonte" }
                        }
                        p.links {
                            a href=(card.url.as_str()) rel="noopener noreferrer nofollow" target="_blank" { "Abrir anúncio na origem" }
                        }
                    }
                    div {
                        h2 { "Descrição" }
                        @if let Some(description) = &detail.description {
                            p.description { (description) }
                        } @else {
                            p.muted { "Não informado pela fonte." }
                        }
                        h2 { "Atributos" }
                        @if detail.attributes.is_empty() {
                            p.muted { "Nenhum atributo informado." }
                        } @else {
                            table.data {
                                @for (key, value) in &detail.attributes {
                                    tr { th scope="row" { (key) } td { (value) } }
                                }
                            }
                        }
                    }
                }
                div.actions {
                    form.inline method="post" action="/ui/favorites" {
                        input type="hidden" name="_csrf" value=(csrf);
                        input type="hidden" name="listing_id" value=(card.listing_id);
                        input type="hidden" name="back" value=(format!("/listings/{}", card.listing_id));
                        @if is_favorite {
                            input type="hidden" name="action" value="remove";
                            button type="submit" { "Remover dos favoritos" }
                        } @else {
                            input type="hidden" name="action" value="add";
                            button type="submit" { "Favoritar" }
                        }
                    }
                    @if !collections.is_empty() {
                        form.inline method="post" action="/ui/favorites" {
                            input type="hidden" name="_csrf" value=(csrf);
                            input type="hidden" name="listing_id" value=(card.listing_id);
                            input type="hidden" name="action" value="add";
                            input type="hidden" name="back" value=(format!("/listings/{}", card.listing_id));
                            label { "Salvar na coleção " }
                            select name="collection_id" {
                                option value="" { "—" }
                                @for collection in collections { option value=(collection.id) { (collection.title) } }
                            }
                            button type="submit" { "Salvar" }
                        }
                    }
                    form.inline method="post" action=(format!("/ui/listings/{}/refresh", card.listing_id)) {
                        input type="hidden" name="_csrf" value=(csrf);
                        button type="submit" { "Revalidar na origem" }
                    }
                }
                h2 { "Monitorar preço" }
                form.inline method="post" action="/ui/watches" {
                    input type="hidden" name="_csrf" value=(csrf);
                    input type="hidden" name="kind" value="listing";
                    input type="hidden" name="listing_id" value=(card.listing_id);
                    label { "Avisar quando o preço ficar abaixo de (R$) " }
                    input type="text" name="target" inputmode="decimal" placeholder="250,00" required;
                    label { " a cada " }
                    select name="interval_seconds" {
                        option value="900" { "15 min" }
                        option value="1800" { "30 min" }
                        option value="3600" selected { "1 h" }
                        option value="21600" { "6 h" }
                        option value="86400" { "24 h" }
                    }
                    button type="submit" { "Criar monitor" }
                }
                h2 { "Histórico de preços" }
                @if prices.is_empty() {
                    p.muted { "Nenhum preço registrado." }
                } @else {
                    table.data {
                        thead { tr { th { "Observado em" } th { "Preço" } th { "Tipo" } th { "Contexto" } } }
                        tbody {
                            @for offer in prices.iter().rev() {
                                tr {
                                    td { (short_time(Some(offer.observed_at))) }
                                    td { (offer.minor_units) " " (offer.currency) " (unidades mínimas)" }
                                    td { (offer.price_kind.as_str()) }
                                    td { (offer.context) }
                                }
                            }
                        }
                    }
                }
                h2 { "Procedência dos campos" }
                @if detail.provenance.is_empty() {
                    p.muted { "Sem registro de procedência." }
                } @else {
                    table.data {
                        thead { tr { th { "Campo" } th { "Método" } th { "Extrator" } th { "Caminho" } th { "Valor bruto (sanitizado)" } } }
                        tbody {
                            @for item in &detail.provenance {
                                tr {
                                    td { (item.field) }
                                    td { (item.method) }
                                    td { (item.extractor_version) }
                                    td { (item.path.as_deref().unwrap_or("—")) }
                                    td { (item.raw.as_deref().unwrap_or("—")) }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
}

fn price_kind_label(card: &ListingCard) -> &'static str {
    use shopper_domain::PriceKind::*;
    match card.price_kind {
        Fixed => "fixo",
        Pix => "Pix",
        Card => "cartão",
        From => "a partir de",
        Bid => "lance",
        Installment => "parcela",
        Coupon => "com cupom",
        Negotiable => "negociável",
        Unknown => "desconhecido",
    }
}

fn availability_label(card: &ListingCard) -> &'static str {
    use shopper_domain::Availability::*;
    match card.availability {
        Available => "disponível",
        OutOfStock => "sem estoque",
        Removed => "removido",
        Sold => "vendido",
        Expired => "expirado",
        Unknown => "não informada pela fonte",
    }
}

// ---------------------------------------------------------------------------
// Favorites
// ---------------------------------------------------------------------------

pub fn favorites(
    principal: &Principal,
    csrf: &str,
    favorites: &[FavoriteView],
    collections: &[Collection],
    names: &[(SourceId, String)],
) -> Html {
    layout(
        "Favoritos",
        Some(principal),
        Some(csrf),
        "favorites",
        html! {
            section.panel {
                h1 { "Favoritos" }
                h2 { "Coleções" }
                form.inline method="post" action="/ui/collections" {
                    input type="hidden" name="_csrf" value=(csrf);
                    input type="hidden" name="action" value="create";
                    label for="title" { "Nova coleção " }
                    input #title type="text" name="title" maxlength="80" placeholder="ex.: RetroGaming 2027" required;
                    button type="submit" { "Criar" }
                }
                @if collections.is_empty() {
                    p.muted { "Nenhuma coleção." }
                } @else {
                    ul.plain {
                        @for collection in collections {
                            li {
                                strong { (collection.title) }
                                " "
                                form.inline method="post" action="/ui/collections" {
                                    input type="hidden" name="_csrf" value=(csrf);
                                    input type="hidden" name="action" value="delete";
                                    input type="hidden" name="collection_id" value=(collection.id);
                                    button.link type="submit" { "excluir coleção" }
                                }
                            }
                        }
                    }
                }
                h2 { "Anúncios favoritos" }
                @if favorites.is_empty() {
                    p.muted { "Nenhum favorito ainda. Favorite um anúncio na tela de detalhes." }
                } @else {
                    ul.cards {
                        @for view in favorites {
                            li.card {
                                div.card-body {
                                    @if let Some(card) = &view.card {
                                        h3 { a href=(format!("/listings/{}", card.listing_id)) { (card.title) } }
                                        p.price { (money(card.price.as_ref())) }
                                        p.meta {
                                            (source_name(names, &card.source_id)) " · " (condition_label(card))
                                            @if let Some(location) = &card.location {
                                                @if let Some(city) = &location.city { " · " (city) }
                                            }
                                            @if card.stale { " · desatualizado" }
                                        }
                                        @if let Some(note) = &view.favorite.note { p.muted { "Nota: " (note) } }
                                    } @else {
                                        p { "Anúncio indisponível no momento." }
                                    }
                                    form.inline method="post" action="/ui/favorites" {
                                        input type="hidden" name="_csrf" value=(csrf);
                                        input type="hidden" name="action" value="remove";
                                        input type="hidden" name="listing_id" value=(view.favorite.listing_id);
                                        input type="hidden" name="back" value="/favorites";
                                        button.link type="submit" { "remover" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
}

// ---------------------------------------------------------------------------
// Monitors and alerts
// ---------------------------------------------------------------------------

fn rule_text(rule: &WatchRule) -> String {
    match rule {
        WatchRule::PriceBelow { target, .. } => format!("preço abaixo de {}", money(Some(target))),
        WatchRule::BackInStock => "voltar ao estoque".to_owned(),
        WatchRule::AvailabilityChanged => "mudança de disponibilidade".to_owned(),
        WatchRule::NewResults { .. } => "novos resultados para a pesquisa".to_owned(),
    }
}

pub fn monitors(
    principal: &Principal,
    csrf: &str,
    watches: &[Watch],
    titles: &BTreeMap<ListingId, String>,
) -> Html {
    layout(
        "Monitores",
        Some(principal),
        Some(csrf),
        "monitors",
        html! {
            section.panel {
                h1 { "Monitores" }
                p.muted { "Cada monitor é avaliado no intervalo escolhido. Alertas só disparam em transições reais; a mesma ocorrência nunca é entregue duas vezes." }
                form.inline method="post" action="/ui/watches" {
                    input type="hidden" name="_csrf" value=(csrf);
                    input type="hidden" name="kind" value="query";
                    label for="wq" { "Monitorar novos resultados para " }
                    input #wq type="search" name="query" placeholder="ex.: snes original" required;
                    label { " até R$ " }
                    input type="text" name="max_price" inputmode="decimal" placeholder="250,00";
                    label { " a cada " }
                    select name="interval_seconds" {
                        option value="900" { "15 min" }
                        option value="1800" { "30 min" }
                        option value="3600" selected { "1 h" }
                        option value="21600" { "6 h" }
                        option value="86400" { "24 h" }
                    }
                    button type="submit" { "Criar monitor de pesquisa" }
                }
                @if watches.is_empty() {
                    p.muted { "Nenhum monitor criado." }
                } @else {
                    table.data {
                        thead { tr { th { "Tipo" } th { "Regra" } th { "Estado" } th { "Intervalo" } th { "Próxima verificação" } th { "Último sucesso" } th { "Ações" } } }
                        tbody {
                            @for watch in watches {
                                tr {
                                    td {
                                        @match watch.kind {
                                            WatchKind::Listing => "Anúncio",
                                            WatchKind::Query => "Pesquisa",
                                        }
                                    }
                                    td {
                                        (rule_text(&watch.rule))
                                        @if let Some(listing) = &watch.listing_id {
                                            br;
                                            a href=(format!("/listings/{listing}")) { (titles.get(listing).cloned().unwrap_or_else(|| listing.to_string())) }
                                        }
                                        @if let Some(query) = &watch.query {
                                            br;
                                            "“" (query.query) "”"
                                        }
                                    }
                                    td { @match watch.state { WatchState::Active => "ativo", WatchState::Paused => "pausado" } }
                                    td { (watch.interval_seconds / 60) " min" }
                                    td { (short_time(Some(watch.next_run_at))) }
                                    td { (short_time(watch.last_success_at)) }
                                    td.actions-cell {
                                        form.inline method="post" action=(format!("/ui/watches/{}/action", watch.id)) {
                                            input type="hidden" name="_csrf" value=(csrf);
                                            @if watch.state == WatchState::Active {
                                                input type="hidden" name="action" value="pause";
                                                button.link type="submit" { "pausar" }
                                            } @else {
                                                input type="hidden" name="action" value="resume";
                                                button.link type="submit" { "retomar" }
                                            }
                                        }
                                        " "
                                        form.inline method="post" action=(format!("/ui/watches/{}/action", watch.id)) {
                                            input type="hidden" name="_csrf" value=(csrf);
                                            input type="hidden" name="action" value="run";
                                            button.link type="submit" { "testar agora" }
                                        }
                                        " "
                                        form.inline method="post" action=(format!("/ui/watches/{}/action", watch.id)) {
                                            input type="hidden" name="_csrf" value=(csrf);
                                            input type="hidden" name="action" value="delete";
                                            button.link type="submit" { "excluir" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
}

pub fn alerts(
    principal: &Principal,
    csrf: &str,
    alerts: &[AlertView],
    unread: u64,
    unread_only: bool,
    names: &[(SourceId, String)],
) -> Html {
    layout(
        "Alertas",
        Some(principal),
        Some(csrf),
        "alerts",
        html! {
            section.panel {
                h1 { "Alertas" }
                p {
                    "Não lidos: " strong { (unread) } " · "
                    @if unread_only {
                        a href="/alerts" { "Ver todos" }
                    } @else {
                        a href="/alerts?unread=1" { "Ver só não lidos" }
                    }
                }
                @if alerts.is_empty() {
                    p.muted { "Nenhum alerta." }
                } @else {
                    ul.plain {
                        @for alert in alerts {
                            li.alert-row {
                                @if let Some(card) = &alert.card {
                                    strong { a href=(format!("/listings/{}", card.listing_id)) { (card.title) } }
                                    br;
                                    span { (money(card.price.as_ref())) }
                                    " · " (condition_label(card))
                                    " · " (source_name(names, &card.source_id))
                                    @if let Some(location) = &card.location {
                                        @if let Some(city) = &location.city { " · " (city) }
                                    }
                                    " · observado em " (short_time(Some(card.observed_at)))
                                } @else {
                                    strong { "Anúncio indisponível" }
                                }
                                br;
                                span.muted { "Evento: " (alert.occurrence.event_kind) " · " (short_time(Some(alert.occurrence.created_at))) }
                                @if alert.occurrence.read_at.is_none() {
                                    " "
                                    form.inline method="post" action=(format!("/ui/alerts/{}/read", alert.occurrence.id)) {
                                        input type="hidden" name="_csrf" value=(csrf);
                                        button.link type="submit" { "marcar como lido" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
}

// ---------------------------------------------------------------------------
// Sources, accounts, administration
// ---------------------------------------------------------------------------

pub fn sources(
    principal: &Principal,
    csrf: &str,
    sources: &[SourceView],
    catalog: &serde_json::Value,
    selected: Option<&str>,
) -> Html {
    let can_admin = principal.has(shopper_domain::auth::Scope::AdminSources);
    let filtered: Vec<_> = sources
        .iter()
        .filter(|view| selected.is_none_or(|tag| view.matches_tags(&[tag])))
        .collect();
    let candidates = catalog["candidates"].as_array();
    let tags: std::collections::BTreeSet<_> = candidates
        .into_iter()
        .flatten()
        .filter_map(|candidate| candidate["tags"].as_array())
        .flatten()
        .filter_map(|tag| tag.as_str())
        .collect();
    let total = candidates.map_or(0, Vec::len);
    let certified_for = |operation: &str| -> usize {
        candidates.map_or(0, |list| {
            list.iter()
                .filter(|c| {
                    c["certified_operations"]
                        .as_array()
                        .is_some_and(|ops| ops.iter().any(|o| o == operation))
                })
                .count()
        })
    };
    let certified_search = certified_for("search");
    let certified_detail = certified_for("get_listing");
    let blocked = candidates.map_or(0, |list| {
        list.iter().filter(|c| c["status"] == "blocked").count()
    });
    layout(
        "Fontes",
        Some(principal),
        Some(csrf),
        "sources",
        html! {
            section.panel {
                h1 { "Fontes" }
                form.row method="get" action="/sources" {
                    label for="tag" { "Filtrar lojas por tag" }
                    select #tag name="tag" {
                        option value="" { "Todas" }
                        @for tag in tags { option value=(tag) selected[selected == Some(tag)] { (tag) } }
                    }
                    button type="submit" { "Filtrar" }
                }
                p.muted {
                    "Candidatas no catálogo: " (total)
                    " · certificadas para busca: " (certified_search)
                    " · certificadas para detalhe: " (certified_detail)
                    " · bloqueadas: " (blocked)
                    ". Certificação exige manifesto, testes, robots/termos revisados e execução real registrada."
                }
                @if filtered.is_empty() && selected.is_some() {
                    p { "Nenhuma loja integrada com esta tag." }
                } @else if sources.is_empty() {
                    p { "Nenhuma fonte carregada. Inicie com --fixtures para as origens sintéticas ou instale manifestos em sources/." }
                } @else {
                    table.data {
                        thead { tr { th { "Fonte" } th { "Tipo" } th { "Versão" } th { "Estado" } th { "Operações" } th { "Saúde" } th { "Ações" } } }
                        tbody {
                            @for view in filtered {
                                tr {
                                    td {
                                        strong { (view.descriptor.name) }
                                        @for tag in &view.tags { " " span.tag { (tag) } }
                                        br;
                                        code { (view.descriptor.id) }
                                        @if view.fixture { " " span.tag { "fixture" } }
                                    }
                                    td { (serde_json::to_value(view.descriptor.kind).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()) }
                                    td { (view.descriptor.version) }
                                    td {
                                        @if view.enabled { "habilitada" } @else if !view.authorized { "bloqueada pela política" } @else { "desabilitada" }
                                    }
                                    td {
                                        @for op in &view.descriptor.operations {
                                            div {
                                                (op.operation.as_str())
                                                @if !op.filters.is_empty() {
                                                    span.muted { " · filtros: " (op.filters.iter().map(|f| f.as_str()).collect::<Vec<_>>().join(", ")) }
                                                }
                                            }
                                        }
                                    }
                                    td {
                                        @if view.health.is_empty() { span.muted { "sem medição" } }
                                        @for h in &view.health {
                                            div {
                                                (h.operation.as_str()) ": " (serde_json::to_value(h.state).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default())
                                                @if let Some(code) = h.last_error_code { " (" (code.as_str()) ")" }
                                                @if let Some(at) = h.last_success_at { " · último sucesso " (short_time(Some(at))) }
                                            }
                                        }
                                    }
                                    td.actions-cell {
                                        @if can_admin {
                                            @if view.authorized {
                                                form.inline method="post" action=(format!("/ui/sources/{}/action", view.descriptor.id)) {
                                                    input type="hidden" name="_csrf" value=(csrf);
                                                    @if view.enabled {
                                                        input type="hidden" name="action" value="disable";
                                                        button.link type="submit" { "desabilitar" }
                                                    } @else {
                                                        input type="hidden" name="action" value="enable";
                                                        button.link type="submit" { "habilitar" }
                                                    }
                                                }
                                                @if view.enabled {
                                                    " "
                                                    form.inline method="post" action=(format!("/ui/sources/{}/action", view.descriptor.id)) {
                                                        input type="hidden" name="_csrf" value=(csrf);
                                                        input type="hidden" name="action" value="probe";
                                                        button.link type="submit" { "testar" }
                                                    }
                                                }
                                            } @else {
                                                span.muted { "somente leitura" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                h2 { "Catálogo de origens candidatas (backlog)" }
                p.muted { "Listadas como candidatas, sem acesso verificado. Estar aqui não é certificação." }
                @if let Some(candidates) = catalog["candidates"].as_array() {
                    table.data {
                        thead { tr { th { "Nome" } th { "Tags" } th { "Estado" } } }
                        tbody {
                            @for candidate in candidates.iter().filter(|c| selected.is_none_or(|tag| c["tags"].as_array().is_some_and(|tags| tags.iter().any(|t| t == tag)))) {
                                tr {
                                    td { (candidate["name"].as_str().unwrap_or("")) }
                                    td {
                                        @for tag in candidate["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()) {
                                            a.tag href=(format!("/sources?tag={tag}")) { (tag) } " "
                                        }
                                    }
                                    td { (candidate["status"].as_str().unwrap_or("")) }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
}

pub fn accounts(
    principal: &Principal,
    csrf: &str,
    accounts: &[SourceAccount],
    api_sources: &[(String, String)],
    browser_sources: &[(String, String)],
    message: Option<&str>,
) -> Html {
    layout(
        "Contas",
        Some(principal),
        Some(csrf),
        "accounts",
        html! {
            section.panel {
                h1 { "Contas em origens" }
                p.muted {
                    "Conecte uma conta usando uma API key oficial. O segredo é enviado direto ao PaapeShopper por HTTPS, "
                    "fica cifrado no servidor e nunca é exibido novamente. O paapeOS cuida da identidade e das permissões; "
                    "o PaapeShopper guarda as credenciais dos marketplaces."
                }
                @if let Some(message) = message {
                    p.notice { (message) }
                }
                @if !browser_sources.is_empty() {
                    h2 { "Entrar com navegador supervisionado" }
                    p.muted { "Você faz o login diretamente no site (inclusive desafios de autenticação); a sessão fica cifrada no PaapeShopper." }
                    form method="post" action="/ui/accounts/login/start" {
                        input type="hidden" name="_csrf" value=(csrf);
                        label {
                            "Loja "
                            select name="source_id" {
                                @for (id, name) in browser_sources {
                                    option value=(id) { (name) }
                                }
                            }
                        }
                        button type="submit" { "Abrir navegador" }
                    }
                }
                @if !api_sources.is_empty() {
                    h2 { "Conectar por API key" }
                    form method="post" action="/ui/accounts/connect" {
                        input type="hidden" name="_csrf" value=(csrf);
                        label {
                            "Origem "
                            select name="source_id" {
                                @for (id, name) in api_sources {
                                    option value=(id) { (name) }
                                }
                            }
                        }
                        label {
                            "Apelido "
                            input type="text" name="label" maxlength="80" autocomplete="off" placeholder="ex.: conta principal";
                        }
                        label {
                            "API key "
                            input type="password" name="api_key" required autocomplete="off" minlength="4" maxlength="4096";
                        }
                        button type="submit" { "Conectar" }
                    }
                } @else {
                    p.muted { "Nenhuma origem com autenticação por API key está carregada neste momento." }
                }
                @if accounts.is_empty() {
                    p { "Nenhuma conta conectada." }
                } @else {
                    table.data {
                        thead { tr { th { "Origem" } th { "Conta (mascarada)" } th { "Estado" } th { "Última validação" } th { "Ações" } } }
                        tbody {
                            @for account in accounts {
                                tr {
                                    td { (account.source_id) }
                                    td { (account.identity_hint.as_deref().unwrap_or("oculta")) }
                                    td { (serde_json::to_value(account.state).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()) }
                                    td { (short_time(account.last_validated_at)) }
                                    td {
                                        @if account.state != shopper_domain::accounts::AccountState::Revoked && principal.has(shopper_domain::auth::Scope::AccountsManage) {
                                            @if browser_sources.iter().any(|(id, _)| id == account.source_id.as_str()) {
                                                form.inline method="post" action=(format!("/ui/accounts/{}/query", account.id)) {
                                                    input type="hidden" name="_csrf" value=(csrf);
                                                    button.link type="submit" { "consultar dados" }
                                                }
                                            } @else {
                                                form.inline method="post" action=(format!("/ui/accounts/{}/verify", account.id)) {
                                                    input type="hidden" name="_csrf" value=(csrf);
                                                    button.link type="submit" { "testar" }
                                                }
                                            }
                                            form.inline method="post" action=(format!("/ui/accounts/{}/revoke", account.id)) {
                                                input type="hidden" name="_csrf" value=(csrf);
                                                button.link type="submit" { "revogar" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
}

pub fn account_login(principal: &Principal, csrf: &str, login_id: &str) -> Html {
    let action = format!("/accounts/login/{login_id}/action");
    let shot = format!("/accounts/login/{login_id}/screen.png?t={csrf}");
    layout(
        "Entrar no site",
        Some(principal),
        Some(csrf),
        "accounts",
        html! {
            section.panel {
                h1 { "Entrar no site" }
                p.muted { "Toque na imagem para clicar. Digite nos campos abaixo; você resolve o login e qualquer desafio diretamente no site. Depois entre na página que quer consultar (ex.: Minhas compras)." }
                form method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(csrf);
                    input type="hidden" name="action" value="click";
                    input type="image" name="shot" src=(shot) width="390" height="780" alt="Tela do navegador";
                }
                form method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(csrf);
                    input type="hidden" name="action" value="type";
                    label { "Digitar " input type="text" name="text" autocomplete="off"; }
                    button type="submit" { "Digitar" }
                }
                form.inline method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(csrf);
                    input type="hidden" name="action" value="key";
                    button type="submit" name="key" value="Enter" { "Enter" }
                    button type="submit" name="key" value="Tab" { "Tab" }
                    button type="submit" name="key" value="Backspace" { "Apagar" }
                }
                form method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(csrf);
                    input type="hidden" name="action" value="navigate";
                    label { "Endereço " input type="url" name="url" value="https://www.mercadolivre.com.br/" autocomplete="off"; }
                    button type="submit" { "Ir" }
                }
                form.inline method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(csrf);
                    input type="hidden" name="action" value="navigate";
                    button type="submit" name="url" value="https://myaccount.mercadolivre.com.br/purchases/list" { "Minhas compras" }
                }
                form method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(csrf);
                    input type="hidden" name="action" value="finish";
                    label { "Apelido " input type="text" name="label" maxlength="80" autocomplete="off" placeholder="ex.: minha conta"; }
                    button type="submit" { "Concluir login" }
                }
                form.inline method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(csrf);
                    input type="hidden" name="action" value="cancel";
                    button.link type="submit" { "Cancelar" }
                }
            }
        },
    )
}

pub fn account_data(
    principal: &Principal,
    csrf: &str,
    data: &shopper_engine::browser::AccountData,
) -> Html {
    layout(
        "Dados da conta",
        Some(principal),
        Some(csrf),
        "accounts",
        html! {
            section.panel {
                h1 { "Dados da conta (só após login)" }
                @if data.needs_login {
                    p.notice { "A sessão expirou ou o site pediu login novamente. Volte às contas e entre de novo." }
                } @else {
                    p.muted { "Consultado em " (short_time(Some(data.checked_at))) " · " (data.url) }
                    h2 { (data.title) }
                    pre { (data.text) }
                }
                p { a href="/accounts" { "Voltar às contas" } }
            }
        },
    )
}

pub fn admin(
    principal: &Principal,
    csrf: &str,
    audit: &[AuditEntry],
    sources: &[SourceView],
) -> Html {
    let can_admin = principal.has(shopper_domain::auth::Scope::AdminSources);

    layout(
        "Administração",
        Some(principal),
        Some(csrf),
        "admin",
        html! {
            section.panel {
                h1 { "Administração" }
                @if !can_admin {
                    p.notice { "Seu token não tem o escopo admin:sources; a auditoria não é exibida." }
                }
                h2 { "Saúde por origem" }
                @if sources.is_empty() {
                    p.muted { "Nenhuma fonte carregada." }
                } @else {
                    table.data {
                        thead { tr { th { "Fonte" } th { "Operação" } th { "Estado" } th { "Falhas seguidas" } th { "Circuito aberto até" } th { "Último erro" } } }
                        tbody {
                            @for view in sources {
                                @for h in &view.health {
                                    tr {
                                        td { (view.descriptor.name) }
                                        td { (h.operation.as_str()) }
                                        td { (serde_json::to_value(h.state).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()) }
                                        td { (h.consecutive_failures) }
                                        td { (short_time(h.circuit_open_until)) }
                                        td { (h.last_error_code.map(|c| c.as_str()).unwrap_or("—")) }
                                    }
                                }
                            }
                        }
                    }
                }
                h2 { "Backup e restauração" }
                p.muted {
                    "Backup online: " code { "paapeshopperd backup --db <banco> --to <arquivo>" }
                    ". Restauração: pare o serviço, copie o arquivo de backup para o caminho do banco e inicie de novo. "
                    "Sessões de origem não entram no backup comum."
                }
                h2 { "Auditoria" }
                @if audit.is_empty() {
                    p.muted { "Nenhuma entrada de auditoria visível." }
                } @else {
                    table.data {
                        thead { tr { th { "Quando" } th { "Ator" } th { "Operação" } th { "Alvo" } th { "Resultado" } } }
                        tbody {
                            @for entry in audit {
                                tr {
                                    td { (short_time(Some(entry.created_at))) }
                                    td { (entry.actor) }
                                    td { (entry.operation) }
                                    td { (entry.target.as_deref().unwrap_or("—")) }
                                    td { (entry.result) }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
}

// Keep the SavedSearch type referenced for documentation links.
#[allow(dead_code)]
fn _anchor(_: &SavedSearch) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progressive_refresh_keeps_the_current_page_across_polls() {
        let id = shopper_domain::SearchId::parse("srch_01j0000000000000000000000a").unwrap();
        let page = SearchPage {
            search_id: id.clone(),
            status: SearchState::Running,
            items: vec![],
            sources: vec![],
            applied_filters: vec![],
            unsupported_filters: vec![],
            excluded: Default::default(),
            next_cursor: Some("next".into()),
            total: 60,
            partial: true,
        };
        let expected = format!(r#"data-fragment-url="/ui/search/{id}/fragment?cursor=current""#);
        let initial = search_fragment(&page, &[], &id, Some("current")).into_string();
        assert!(initial.contains(&expected));
        assert!(initial.contains("?cursor=next"));
        let first = search_fragment(&page, &[], &id, None).into_string();
        assert!(first.contains(&format!(r#"data-fragment-url="/ui/search/{id}/fragment""#)));
    }
}
