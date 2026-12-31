//! The pages around the shop: signing in, favorites, monitors, alerts,
//! stores, accounts and administration. Everything dynamic is escaped by
//! Maud; what a listing says is only ever text, never HTML.

use std::collections::BTreeMap;

use maud::{html, Html};
use shopper_domain::accounts::SourceAccount;
use shopper_domain::facets::Facet;
use shopper_domain::ports::{AlertView, AuditEntry, Collection, FavoriteView};
use shopper_domain::search::SourceRunState;
use shopper_domain::source::OperationName;
use shopper_domain::watch::{Watch, WatchKind, WatchRule, WatchState};
use shopper_domain::{AccountId, ListingId, Money, SourceId};
use shopper_engine::official::Connection;
use shopper_engine::sources::{catalog, catalog_entry, catalog_groups, SourceView};

use crate::ask::Ask;
use crate::connect;
use crate::offer::interval_select;
use crate::results::store_state;
use crate::shell::{
    ago, bare, condition_name, count, icon, layout, moment as short_time, money, offer, offer_card,
    until, Frame, Shell,
};

fn frame<'a>(title: &'a str, active: &'a str) -> Frame<'a> {
    Frame {
        title,
        active,
        ..Default::default()
    }
}

fn word(value: impl serde::Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The words of the store contract as a person reads them; one that is not
/// here is shown as it is.
fn plain(word: &str) -> &str {
    match word {
        "search" => "busca",
        "get_listing" => "anúncio",
        "marketplace" => "marketplace",
        "classifieds" => "classificados",
        "retail" => "varejo",
        "auction" => "leilão",
        "comparator" => "comparador",
        "b2b" => "atacado",
        "specialized" => "especializada",
        "candidate" => "candidata",
        "awaiting_authorization" => "espera autorização da loja",
        "certified" => "certificada",
        "healthy" => "respondendo",
        "degraded" => "com falhas",
        "blocked" => "bloqueada",
        "unknown" => "sem medição",
        "active" => "ativa",
        "connecting" => "conectando",
        "disconnected" => "desconectada",
        "action_required" => "pede sua ação",
        "expired" => "expirada",
        "revoked" => "revogada",
        other => other,
    }
}

pub fn simple_page(title: &str, message: &str) -> Html {
    bare(
        title,
        html! {
            section.panel.glass.narrow {
                h1 { (title) }
                p { (message) }
                a.main-button href="/" { "Ir para o início" }
            }
        },
    )
}

pub fn message_page(shell: &Shell, message: &str) -> Html {
    layout(
        &frame("Aviso", ""),
        shell,
        html! {
            section.panel.glass.narrow {
                h1 { "Aviso" }
                p { (message) }
                a.main-button href="/" { "Ir para o início" }
            }
        },
    )
}

/// `next` is where the person was going; it is already a path of this server.
pub fn login(error: Option<&str>, next: &str) -> Html {
    bare(
        "Entrar",
        html! {
            section.panel.glass.narrow {
                h1 { "Entrar" }
                @if let Some(error) = error { p.problem role="alert" { (error) } }
                form.fields method="post" action="/login" {
                    input type="hidden" name="next" value=(next);
                    label { span { "Token pessoal" } input type="password" name="token" autocomplete="off" required autofocus; }
                    button.main-button type="submit" { "Entrar" }
                }
                p.muted { "O token é criado no servidor com " code { "paapeshopperd token create" } ". Ele fica só neste navegador." }
                // The cookie does not come with a link opened from another
                // site; this one starts here, so it does.
                p.muted { "Já entrou neste navegador? " a href=(next) { "Continuar" } }
            }
        },
    )
}

/// Signing out of what paapeOS opened is signing out of paapeOS.
pub fn signed_in_by_paapeos(shell: &Shell) -> Html {
    layout(
        &frame("Sair", ""),
        shell,
        html! {
            section.panel.glass.narrow {
                h1 { "Sair pelo paapeOS" }
                p { "Quem abriu o PaapeShopper foi a sua entrada no paapeOS. Ao sair de lá, o PaapeShopper também fecha." }
                @if let Some(url) = &shell.paapeos_url { a.main-button href=(url) { "Abrir o paapeOS" } }
                @else { p.muted { "Abra o paapeOS e use Sair no menu da sua conta." } }
            }
        },
    )
}

// ---------------------------------------------------------------------------
// Favorites
// ---------------------------------------------------------------------------

pub fn favorites(shell: &Shell, favorites: &[FavoriteView], collections: &[Collection]) -> Html {
    layout(
        &frame("Favoritos", "favorites"),
        shell,
        html! {
            div.page-head { h1 { "Favoritos" } p.tally { (count(favorites.len(), "anúncio", "anúncios")) } }
            @if favorites.is_empty() {
                div.nothing {
                    h2 { "Nenhum favorito" }
                    p { "Toque no coração de um anúncio para guardar aqui." }
                }
            } @else {
                ul.offers {
                    @for view in favorites {
                        @if let Some(card) = &view.card {
                            @if let Some(note) = &view.favorite.note {
                                li.reasoned { p.reason { (note) } (offer(card, shell, "/favorites", false)) }
                            } @else {
                                (offer_card(card, shell, "/favorites", false))
                            }
                        }
                    }
                }
            }
            section.panel.glass {
                h2 { "Coleções" }
                @if !collections.is_empty() {
                    ul.lines {
                        @for collection in collections {
                            li {
                                b { (collection.title) }
                                form method="post" action="/ui/collections" {
                                    input type="hidden" name="_csrf" value=(shell.csrf);
                                    input type="hidden" name="action" value="delete";
                                    input type="hidden" name="collection_id" value=(collection.id);
                                    button.link type="submit" { "Excluir" }
                                }
                            }
                        }
                    }
                }
                form.fields.in-line method="post" action="/ui/collections" {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="create";
                    label { span { "Nova coleção" } input type="text" name="title" maxlength="80" placeholder="Consoles de 1990" required; }
                    button.quiet-button type="submit" { "Criar" }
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
        WatchRule::PriceBelow { target, .. } => format!("Preço abaixo de {}", money(target)),
        WatchRule::PriceDropped { percent } => format!("Preço cair {percent}% ou mais"),
        WatchRule::LowestPrice => "Menor preço já visto".to_owned(),
        WatchRule::BackInStock => "Voltar ao estoque".to_owned(),
        WatchRule::AvailabilityChanged => "Mudança de disponibilidade".to_owned(),
        WatchRule::NewResults { .. } => "Anúncios novos na busca".to_owned(),
    }
}

pub fn alert_reason(event_kind: &str) -> &'static str {
    match event_kind {
        "price_below" => "Preço abaixo do alvo",
        "price_dropped" => "Preço caiu",
        "lowest_price" => "Menor preço já visto",
        "back_in_stock" => "Voltou ao estoque",
        "availability_changed" => "Mudou de disponibilidade",
        "new_result" => "Anúncio novo",
        _ => "Novidade",
    }
}

/// The price a fall was measured from, when the alert is about one.
fn price_before(payload: &serde_json::Value) -> Option<Money> {
    serde_json::from_value(payload.get("before")?.clone()).ok()
}

fn every(seconds: u32) -> String {
    match seconds {
        86_400 => "1 dia".to_owned(),
        s if s >= 3_600 => format!("{} h", s / 3_600),
        s => format!("{} min", s / 60),
    }
}

pub fn monitors(shell: &Shell, watches: &[Watch], titles: &BTreeMap<ListingId, String>) -> Html {
    let active = watches
        .iter()
        .filter(|watch| watch.state == WatchState::Active)
        .count();
    layout(
        &frame("Monitores", "monitors"),
        shell,
        html! {
            div.page-head { h1 { "Monitores" } p.tally { (count(active, "ativo", "ativos")) " de " (watches.len()) } }
            @if watches.is_empty() {
                div.nothing { h2 { "Nenhum monitor" } p { "Crie um abaixo, ou use “Monitorar preço” em um anúncio." } }
            } @else {
                ul.watches {
                    @for watch in watches { (watch_row(shell, watch, titles)) }
                }
            }
            section.panel.glass {
                h2 { "Avisar de anúncios novos" }
                form.fields.in-line method="post" action="/ui/watches" {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="kind" value="query";
                    label { span { "Busca" } input type="search" name="query" maxlength="256" placeholder="snes original" required; }
                    label { span { "Preço máximo" } input type="text" name="max_price" inputmode="decimal" placeholder="Sem limite"; }
                    label { span { "Conferir a cada" } (interval_select()) }
                    button.quiet-button type="submit" { "Criar monitor" }
                }
            }
        },
    )
}

fn watch_row(shell: &Shell, watch: &Watch, titles: &BTreeMap<ListingId, String>) -> Html {
    let on = watch.state == WatchState::Active;
    let act = |action: &str, label: &str| {
        html! {
            form method="post" action=(format!("/ui/watches/{}/action", watch.id)) {
                input type="hidden" name="_csrf" value=(shell.csrf);
                input type="hidden" name="action" value=(action);
                button.quiet-button type="submit" { (label) }
            }
        }
    };
    html! {
        li.watch.glass {
            i.dot data-tone=(if on { "good" } else { "off" }) {}
            div.watch-what {
                @match watch.kind {
                    WatchKind::Listing => @if let Some(id) = &watch.listing_id {
                        a href=(format!("/listings/{id}")) { (titles.get(id).map_or("Anúncio", String::as_str)) }
                    },
                    WatchKind::Query => @if let Some(query) = &watch.query {
                        @let ask = {
                            let mut ask = Ask::new(&query.query).priced(None, query.filters.max_price.clone());
                            for condition in &query.filters.conditions { ask = ask.toggled(Facet::Condition, condition.as_str()); }
                            for source in &query.sources { ask = ask.toggled(Facet::Store, source.as_str()); }
                            ask
                        };
                        a href=(ask.href()) { "“" (query.query) "”" }
                        span.limits {
                            @if let Some(max) = &query.filters.max_price { " até " (money(max)) }
                            @for condition in &query.filters.conditions { " · " (condition_name(condition.as_str())) }
                            @for source in &query.sources { " · " (shell.store(source)) }
                        }
                    },
                }
                p { (rule_text(&watch.rule)) " · a cada " (every(watch.interval_seconds)) }
                p.muted {
                    @if on { span title=(short_time(Some(watch.next_run_at))) { "Próxima conferência " (until(shell.now, watch.next_run_at)) } } @else { "Pausado" }
                    @match watch.last_success_at {
                        Some(at) => { " · última resposta " (ago(shell.now, at)) }
                        None => { " · ainda sem resposta" }
                    }
                }
            }
            div.watch-acts {
                @if on { (act("run", "Conferir agora")) (act("pause", "Pausar")) } @else { (act("resume", "Retomar")) }
                (act("delete", "Excluir"))
            }
        }
    }
}

pub fn alerts(shell: &Shell, alerts: &[AlertView], unread_only: bool) -> Html {
    layout(
        &frame("Alertas", "alerts"),
        shell,
        html! {
            div.page-head {
                h1 { "Alertas" }
                @if let Some(unread) = shell.unread { p.tally { (count(unread as usize, "não lido", "não lidos")) } }
                nav.segmented aria-label="Quais alertas" {
                    a href="/alerts" aria-current=[(!unread_only).then_some("true")] { "Todos" }
                    a href="/alerts?unread=1" aria-current=[unread_only.then_some("true")] { "Não lidos" }
                }
            }
            @if alerts.is_empty() {
                div.nothing {
                    h2 { @if unread_only { "Tudo lido" } @else { "Nenhum alerta" } }
                    p { "Os monitores avisam aqui quando algo muda. " a href="/monitors" { "Ver monitores" } }
                }
            } @else {
                ul.offers {
                    @for alert in alerts {
                        li.reasoned.unread[alert.occurrence.read_at.is_none()] {
                            p.reason { (icon("bell")) (alert_reason(&alert.occurrence.event_kind)) " · " (ago(shell.now, alert.occurrence.created_at))
                                @if let Some(before) = price_before(&alert.occurrence.payload) { " · era " (money(&before)) }
                            }
                            @match &alert.card {
                                Some(card) => (offer(card, shell, "/alerts", false)),
                                None => article.offer { div.offer-body { p { "Anúncio indisponível" } } },
                            }
                            @if alert.occurrence.read_at.is_none() {
                                form method="post" action=(format!("/ui/alerts/{}/read", alert.occurrence.id)) {
                                    input type="hidden" name="_csrf" value=(shell.csrf);
                                    button.quiet-button.wide type="submit" { "Marcar como lido" }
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

/// How a store of the page stands, told in a few words.
fn store_words(shell: &Shell, view: &SourceView) -> (&'static str, String) {
    if !view.authorized {
        return ("off", "Não pode ser lida".to_owned());
    }
    if !view.enabled {
        return ("off", "Desligada".to_owned());
    }
    let Some(health) = view
        .health
        .iter()
        .find(|health| health.operation == OperationName::Search)
    else {
        return ("wait", "Ainda não foi buscada".to_owned());
    };
    let last = health
        .last_success_at
        .map(|at| format!("última resposta {}", ago(shell.now, at)));
    match health.last_error_code {
        None => match last {
            Some(last) => ("good", format!("Respondendo, {last}")),
            None => ("wait", "Ainda não foi buscada".to_owned()),
        },
        Some(code) => {
            let (_, text) = store_state(SourceRunState::from_error_code(code));
            let last = last.map(|last| format!(", {last}")).unwrap_or_default();
            ("bad", format!("{text}{last}"))
        }
    }
}

fn store_row(shell: &Shell, view: &SourceView, can_admin: bool) -> Html {
    let (tone, words) = store_words(shell, view);
    let id = &view.descriptor.id;
    let reason = catalog_entry(id.as_str()).map_or("", |entry| entry.reason.as_str());
    html! {
        li.store-row {
            i.dot data-tone=(tone) {}
            div {
                b { (view.descriptor.name) }
                @if view.fixture { " " span.tag { "teste" } }
                span { (words) }
                @if !reason.is_empty() { span { (reason) } }
            }
            @if can_admin && view.authorized {
                @if view.enabled {
                    form method="post" action=(format!("/ui/sources/{id}/action")) {
                        input type="hidden" name="_csrf" value=(shell.csrf);
                        input type="hidden" name="action" value="probe";
                        button.link type="submit" aria-label=(format!("Testar {}", view.descriptor.name)) { "Testar" }
                    }
                }
                form method="post" action=(format!("/ui/sources/{id}/action")) {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value=(if view.enabled { "disable" } else { "enable" });
                    button.switch type="submit" role="switch" aria-checked=(view.enabled) aria-label=(view.descriptor.name) { i {} }
                }
            }
        }
    }
}

/// Whether turning the store on is enough for it to be searched.
pub fn can_switch(view: &SourceView) -> bool {
    view.authorized
        && view
            .descriptor
            .operation(OperationName::Search)
            .is_some_and(|search| !search.auth.requires_account())
}

/// The stores by group: the ones that are searched, with a switch each and one
/// for the group, and why the others are not.
pub fn sources(
    shell: &Shell,
    sources: &[SourceView],
    tag: Option<&str>,
    connections: &[(SourceId, Connection)],
    devices: &Html,
) -> Html {
    let can_admin = shell
        .principal
        .has(shopper_domain::auth::Scope::AdminSources);
    let of_tag = |tags: &[String]| tag.is_none_or(|tag| tags.iter().any(|known| known == tag));
    // A store that is only followed, or that asks for a sign-in nobody made, is
    // told beside the ones that are not searched.
    let searched: Vec<&SourceView> = sources
        .iter()
        .filter(|view| {
            view.enabled && view.descriptor.supports(OperationName::Search)
                || can_switch(view)
                || connections.iter().any(|(id, state)| {
                    *id == view.descriptor.id && *state == Connection::SwitchedOff
                })
        })
        .collect();
    let on = searched.iter().filter(|view| view.enabled).count();
    let tags: std::collections::BTreeSet<&str> = catalog()
        .iter()
        .flat_map(|entry| entry.tags.iter().map(String::as_str))
        .collect();
    layout(
        &frame("Lojas", "sources"),
        shell,
        html! {
            div.page-head {
                h1 { "Lojas" }
                p.tally { b { (on) } " de " (count(searched.len(), "loja ligada", "lojas ligadas")) }
                form.tag-form method="get" action="/sources" {
                    select name="tag" aria-label="Mostrar só uma categoria" {
                        option value="" { "Todas as categorias" }
                        @for known in tags { option value=(known) selected[tag == Some(known)] { (known) } }
                    }
                    button.quiet-button type="submit" { "Mostrar" }
                }
            }
            @if searched.is_empty() {
                div.nothing { h2 { "Nenhuma loja carregada" } p { "Inicie o servidor com a pasta de lojas (" code { "--sources" } ")." } }
            }
            (devices)
            @for (id, connection) in connections {
                @if sources.iter().any(|view| view.descriptor.id == *id && of_tag(&view.tags)) {
                    @let name = shell.store(id);
                    section.unconnected.glass aria-label=(name) {
                        @let by_device = connection.missing().is_some()
                            && sources.iter().any(|view| view.descriptor.id == *id && view.enabled);
                        p { b { (name) } ": "
                            @if by_device { "lida por um aparelho seu" }
                            @else { (connection.missing().unwrap_or("conectado à sua conta")) }
                            "."
                        }
                        (connect::button(id, &name))
                    }
                }
            }
            div.store-groups {
                @for group in catalog_groups() {
                    @let here: Vec<&&SourceView> = searched.iter().filter(|view| view.group() == group && of_tag(&view.tags)).collect();
                    @let away: Vec<_> = catalog().iter()
                        .filter(|entry| entry.group == group && of_tag(&entry.tags))
                        .filter(|entry| !searched.iter().any(|view| view.descriptor.id.as_str() == entry.id))
                        .collect();
                    @if !here.is_empty() || !away.is_empty() {
                        @let lit = here.iter().filter(|view| view.enabled).count();
                        section.store-group.glass aria-label=(group) {
                            header {
                                div {
                                    h2 { (group) }
                                    @if here.is_empty() { p { "Nenhuma pode ser buscada" } }
                                    @else { p { (lit) " de " (here.len()) " ligadas" } }
                                }
                                @if can_admin && !here.is_empty() {
                                    form method="post" action="/ui/sources" {
                                        input type="hidden" name="_csrf" value=(shell.csrf);
                                        input type="hidden" name="group" value=(group);
                                        @if let Some(tag) = tag { input type="hidden" name="tag" value=(tag); }
                                        @if lit < here.len() { button.quiet-button type="submit" name="action" value="enable" { "Ligar todas" } }
                                        @if lit > 0 { button.quiet-button type="submit" name="action" value="disable" { "Desligar todas" } }
                                    }
                                }
                            }
                            @if !here.is_empty() { ul { @for view in here { (store_row(shell, view, can_admin)) } } }
                            @if !away.is_empty() {
                                details {
                                    summary { (count(away.len(), "loja não é buscada", "lojas não são buscadas")) }
                                    ul {
                                        @for entry in away {
                                            li.store-row {
                                                i.dot data-tone="off" {}
                                                div {
                                                    b { (entry.name) }
                                                    span { @if entry.reason.is_empty() { "Ninguém conferiu ainda se esta loja pode ser lida." } @else { (entry.reason) } }
                                                }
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

pub fn accounts(
    shell: &Shell,
    accounts: &[SourceAccount],
    api_sources: &[(String, String)],
    browser_sources: &[(String, String)],
    official: &[AccountId],
    message: Option<&str>,
) -> Html {
    layout(
        &frame("Contas", "accounts"),
        shell,
        html! {
            section.panel.glass {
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
                        input type="hidden" name="_csrf" value=(shell.csrf);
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
                        input type="hidden" name="_csrf" value=(shell.csrf);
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
                    div.scroll { table.data {
                        thead { tr { th { "Origem" } th { "Conta (mascarada)" } th { "Estado" } th { "Última validação" } th { "Ações" } } }
                        tbody {
                            @for account in accounts {
                                tr {
                                    td { (account.source_id) }
                                    td { (account.identity_hint.as_deref().unwrap_or("oculta")) }
                                    td { (plain(&word(account.state))) }
                                    td { (short_time(account.last_validated_at)) }
                                    td {
                                        @if account.state != shopper_domain::accounts::AccountState::Revoked && shell.principal.has(shopper_domain::auth::Scope::AccountsManage) {
                                            @if official.contains(&account.id) {
                                                a href=(connect::href(&account.source_id)) { "ver conexão" } " "
                                            } @else if browser_sources.iter().any(|(id, _)| id == account.source_id.as_str()) {
                                                form.inline method="post" action=(format!("/ui/accounts/{}/query", account.id)) {
                                                    input type="hidden" name="_csrf" value=(shell.csrf);
                                                    button.link type="submit" { "consultar dados" }
                                                }
                                            } @else {
                                                form.inline method="post" action=(format!("/ui/accounts/{}/verify", account.id)) {
                                                    input type="hidden" name="_csrf" value=(shell.csrf);
                                                    button.link type="submit" { "testar" }
                                                }
                                            }
                                            form.inline method="post" action=(format!("/ui/accounts/{}/revoke", account.id)) {
                                                input type="hidden" name="_csrf" value=(shell.csrf);
                                                button.link type="submit" { "revogar" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } }
                }
            }
        },
    )
}

pub fn account_login(shell: &Shell, login_id: &str) -> Html {
    let action = format!("/accounts/login/{login_id}/action");
    let shot = format!(
        "/accounts/login/{login_id}/screen.png?t={}",
        shell.now.unix_timestamp()
    );
    layout(
        &frame("Entrar no site", "accounts"),
        shell,
        html! {
            section.panel.glass {
                h1 { "Entrar no site" }
                p.muted { "Toque na imagem para clicar. Digite nos campos abaixo; você resolve o login e qualquer desafio diretamente no site. Depois entre na página que quer consultar (ex.: Minhas compras)." }
                form method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="click";
                    input type="image" name="shot" src=(shot) width="390" height="780" alt="Tela do navegador";
                }
                form method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="type";
                    label { "Digitar " input type="text" name="text" autocomplete="off"; }
                    button type="submit" { "Digitar" }
                }
                form.inline method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="key";
                    button type="submit" name="key" value="Enter" { "Enter" }
                    button type="submit" name="key" value="Tab" { "Tab" }
                    button type="submit" name="key" value="Backspace" { "Apagar" }
                }
                form method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="navigate";
                    label { "Endereço " input type="url" name="url" value="https://www.mercadolivre.com.br/" autocomplete="off"; }
                    button type="submit" { "Ir" }
                }
                form.inline method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="navigate";
                    button type="submit" name="url" value="https://myaccount.mercadolivre.com.br/purchases/list" { "Minhas compras" }
                }
                form method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="finish";
                    label { "Apelido " input type="text" name="label" maxlength="80" autocomplete="off" placeholder="ex.: minha conta"; }
                    button type="submit" { "Concluir login" }
                }
                form.inline method="post" action=(action) {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="cancel";
                    button.link type="submit" { "Cancelar" }
                }
            }
        },
    )
}

pub fn account_data(shell: &Shell, data: &shopper_engine::browser::AccountData) -> Html {
    layout(
        &frame("Dados da conta", "accounts"),
        shell,
        html! {
            section.panel.glass {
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

pub fn admin(shell: &Shell, audit: &[AuditEntry], sources: &[SourceView], erases: bool) -> Html {
    let can_admin = shell
        .principal
        .has(shopper_domain::auth::Scope::AdminSources);

    layout(
        &frame("Administração", "admin"),
        shell,
        html! {
            section.panel.glass {
                h1 { "Administração" }
                @if !can_admin {
                    p.notice { "Seu token não tem o escopo admin:sources; a auditoria não é exibida." }
                }
                h2 { "Saúde por origem" }
                @if sources.is_empty() {
                    p.muted { "Nenhuma fonte carregada." }
                } @else {
                    div.scroll { table.data {
                        thead { tr { th { "Loja" } th { "Operação" } th { "Estado" } th { "Falhas seguidas" } th { "Circuito aberto até" } th { "Último erro" } } }
                        tbody {
                            @for view in sources {
                                @for h in &view.health {
                                    tr {
                                        td { (view.descriptor.name) }
                                        td { (plain(h.operation.as_str())) }
                                        td { (plain(&word(h.state))) }
                                        td { (h.consecutive_failures) }
                                        td { (short_time(h.circuit_open_until)) }
                                        td { (h.last_error_code.map(|c| c.as_str()).unwrap_or("—")) }
                                    }
                                }
                            }
                        }
                    } }
                }
                h2 { "Backup e restauração" }
                p.muted {
                    "Backup online: " code { "paapeshopperd backup --db <banco> --to <arquivo>" }
                    ". Restauração: pare o serviço, copie o arquivo de backup para o caminho do banco e inicie de novo. "
                    "Sessões de origem não entram no backup comum."
                }
                @if erases { (crate::requests::erase_form(shell)) }
                h2 { "Auditoria" }
                @if audit.is_empty() {
                    p.muted { "Nenhuma entrada de auditoria visível." }
                } @else {
                    div.scroll { table.data {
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
                    } }
                }
            }
        },
    )
}
