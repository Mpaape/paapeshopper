//! The results of a search: filters with counts, active choices, order,
//! layout and the offers. The whole part under the header is one fragment,
//! so a script can swap it without moving the page.

use maud::{html, Html};
use shopper_domain::facets::{
    Facet, FacetChoice, FacetGroup, SHIPPING_FREE, SHIPPING_STATED, UNKNOWN,
};
use shopper_domain::matching::WordMatch;
use shopper_domain::search::{
    exclusion, SearchPage, SearchState, SortOrder, SourceRunState, SourceStatus,
};
use shopper_domain::PriceKind;
use shopper_engine::storefront::{AbsentWhy, Results, Together};

use crate::ask::{price_text, Ask, ORDERS};
use crate::connect;
use crate::shell::{
    ago, availability_name, condition_name, count, icon, layout, money, money_or_unknown, offer,
    search_box, Frame, Shell,
};

/// Choices of a group shown before the rest folds.
const SHOWN: usize = 6;

pub fn page(shell: &Shell, ask: &Ask, results: &Results) -> Html {
    layout(
        &Frame {
            title: &ask.query,
            active: "search",
            query: &ask.query,
            reload_without_script: !results.status.status.is_terminal(),
        },
        shell,
        part(shell, ask, results),
    )
}

/// A search that ended with no offer at all has nothing to filter, to order
/// or to lay out: the page then shows no control that would do nothing.
fn bare(results: &Results) -> bool {
    results.status.status.is_terminal() && results.collected == 0
}

pub fn part(shell: &Shell, ask: &Ask, results: &Results) -> Html {
    let running = !results.status.status.is_terminal();
    let bare = bare(results);
    html! {
        div.shop #results data-running=(running) data-url=(ask.href()) data-seen=(answers(&results.status)) {
            (progress(shell, ask, results))
            (who_answered(shell, ask, results))
            div.shop-in.alone[bare] {
                @if !bare {
                    aside.filters.sheet.glass #filters aria-label="Filtros" { (filters(shell, ask, results)) }
                }
                section.found aria-label="Resultados" {
                    (head(shell, ask, results))
                    (chips(shell, ask))
                    (body(shell, ask, results))
                }
            }
            @if !bare {
                (phone_bar(ask))
                div.sheet.sort-sheet.glass #sort {
                    div.sheet-head { h2 { "Ordenar" } a.icon-button href="#main" data-close aria-label="Fechar" { (icon("close")) } }
                    nav.sort-list aria-label="Ordem dos resultados" { (order_links(ask)) }
                }
                a.scrim href="#main" data-close tabindex="-1" aria-hidden="true" {}
            }
        }
    }
}

fn head(shell: &Shell, ask: &Ask, results: &Results) -> Html {
    let narrowed = results.total != results.collected;
    // Prices of another kind, and what is not the product, are not mixed into
    // a price order: a person has to know that the list starts again.
    let mut after = Vec::new();
    if matches!(ask.order, SortOrder::PriceAsc | SortOrder::PriceDesc) {
        let some = |n: usize| 0 < n && n < results.total;
        for (kind, n) in &results.other_prices {
            if some(*n) {
                after.push(format!("{n} {}", other_price(*kind)));
            }
        }
        if some(results.only_mentioned) {
            after.push(format!(
                "{} que só citam “{}”",
                results.only_mentioned, ask.query
            ));
        }
    }
    html! {
        div.found-head {
            div {
                h1 { (ask.query) }
                p.tally role="status" {
                    @if narrowed {
                        b { (results.total) } " de " (count(results.collected, "anúncio", "anúncios"))
                    } @else {
                        b { (results.total) } (if results.total == 1 { " anúncio" } else { " anúncios" })
                    }
                    @if results.products < results.total {
                        " em " (count(results.products, "produto", "produtos"))
                    }
                    @if results.without_price > 0 {
                        " · " (count(results.without_price, "sem preço ficou", "sem preço ficaram")) " fora da faixa"
                    }
                    @if !after.is_empty() { " · por último: " (after.join(", ")) }
                }
                @if results.part_of_words > 0 {
                    p.tally {
                        a.text-link href=(ask.with_part_of_words(!ask.refinement.part_of_words).href()) data-swap data-key="words" {
                            @if ask.refinement.part_of_words { "Ocultar " (results.part_of_words) " com parte das palavras" }
                            @else { "Ver mais " (results.part_of_words) " com parte das palavras" }
                        }
                    }
                }
                @if results.status.status.is_terminal() && results.collected > 0 {
                    @match results.words {
                        WordMatch::All => {}
                        WordMatch::Some => p.muted { "Nenhum anúncio tem todas as palavras. Estes têm parte delas." }
                        WordMatch::None => p.muted { "Nenhum anúncio tem “" (ask.query) "”. Estes são os que as lojas responderam; confira a escrita." }
                    }
                }
            }
            div.found-tools {
                @if !bare(results) {
                    nav.segmented.wide aria-label="Ordem dos resultados" { (order_links(ask)) }
                    nav.segmented aria-label="Apresentação" {
                        a href=(ask.laid_out(false).href()) data-swap aria-current=[(!ask.list).then_some("true")] aria-label="Em grade" { (icon("grid")) }
                        a href=(ask.laid_out(true).href()) data-swap aria-current=[ask.list.then_some("true")] aria-label="Em lista" { (icon("rows")) }
                    }
                }
                (keep(shell, ask))
            }
        }
    }
}

/// Keeping a search, and being told of what is new in it.
fn keep(shell: &Shell, ask: &Ask) -> Html {
    let href = ask.at_page(1).href();
    let held = ask.keepable();
    let kept = shell.saved.iter().any(|(_, saved)| *saved == held.href());
    // What a saved search cannot hold is said, not dropped in silence.
    let missing: Vec<String> = ask
        .refinement
        .chosen
        .iter()
        .filter(|(facet, values)| held.refinement.chosen.get(facet) != Some(values))
        .map(|(facet, _)| facet_title(*facet).to_lowercase())
        .collect();
    html! {
        form method="post" action="/ui/saved" {
            input type="hidden" name="_csrf" value=(shell.csrf);
            input type="hidden" name="back" value=(href);
            input type="hidden" name="action" value=(if kept { "remove" } else { "add" });
            button.quiet-button type="submit" aria-pressed=(kept) { (icon("star")) (if kept { "Salva" } else { "Salvar busca" }) }
        }
        form method="post" action="/ui/watches" {
            input type="hidden" name="_csrf" value=(shell.csrf);
            input type="hidden" name="kind" value="query";
            input type="hidden" name="interval_seconds" value="3600";
            input type="hidden" name="ask" value=(held.href());
            button.quiet-button type="submit" { (icon("bell")) "Avisar novidades" }
        }
        @if !missing.is_empty() { p.muted { "Salvar e avisar não guardam: " (missing.join(", ")) "." } }
    }
}

fn order_links(ask: &Ask) -> Html {
    html! {
        @for (order, _, label) in ORDERS {
            a href=(ask.ordered(order).href()) data-swap aria-current=[(ask.order == order).then_some("true")] { (label) }
        }
    }
}

// ---------------------------------------------------------------------------
// Filters
// ---------------------------------------------------------------------------

fn facet_title(facet: Facet) -> &'static str {
    match facet {
        Facet::Store => "Loja",
        Facet::Kind => "Tipo de produto",
        Facet::Tag => "Categoria da loja",
        Facet::Payment => "Tipo de preço",
        Facet::Condition => "Condição",
        Facet::Shipping => "Frete",
        Facet::Place => "Localização",
        Facet::Seller => "Vendedor",
        Facet::Availability => "Disponibilidade",
    }
}

fn other_price(kind: PriceKind) -> &'static str {
    match kind {
        PriceKind::Pix => "com preço só no Pix",
        PriceKind::Card => "com preço só no cartão",
        PriceKind::From => "com preço “a partir de”",
        PriceKind::Bid => "com lance de leilão",
        _ => "com outro tipo de preço",
    }
}

fn payment_name(kind: &str) -> &str {
    match kind {
        "fixed" => "Comum",
        "pix" => "Só no Pix",
        "card" => "Só no cartão",
        "from" => "A partir de",
        "bid" => "Lance de leilão",
        "installment" => "Parcela",
        "coupon" => "Com cupom",
        other => other,
    }
}

fn choice_name(shell: &Shell, facet: Facet, value: &str) -> String {
    match (facet, value) {
        (Facet::Store, id) => shell
            .names
            .iter()
            .find(|(source, _)| source.as_str() == id)
            .map_or_else(|| id.to_owned(), |(_, name)| name.clone()),
        (Facet::Condition, value) => condition_name(value).to_owned(),
        (Facet::Payment, UNKNOWN) => "Sem preço".to_owned(),
        (Facet::Payment, value) => payment_name(value).to_owned(),
        (Facet::Availability, value) => availability_name(value).to_owned(),
        (Facet::Shipping, SHIPPING_FREE) => "Grátis".to_owned(),
        (Facet::Shipping, SHIPPING_STATED) => "Com valor ou regra".to_owned(),
        (Facet::Place, UNKNOWN) => "Não informada".to_owned(),
        (_, UNKNOWN) => "Não informado".to_owned(),
        (_, value) => value.to_owned(),
    }
}

fn filters(shell: &Shell, ask: &Ask, results: &Results) -> Html {
    // A group that cannot tell offers apart is not a filter: every choice
    // of it would leave the same offers that are already there.
    let useful = |group: &&FacetGroup| {
        group.choices.iter().any(|choice| choice.chosen)
            || group
                .choices
                .iter()
                .any(|choice| (choice.count as usize) < results.total)
            || group.facet == Facet::Store && !group.choices.is_empty()
    };
    html! {
        div.sheet-head {
            h2 { "Filtros" }
            @if !ask.refinement.is_empty() { a.text-link href=(ask.cleared().href()) data-swap { "Limpar" } }
            a.icon-button.phone href="#main" data-close aria-label="Fechar" { (icon("close")) }
        }
        div.sheet-scroll {
            @for group in results.groups.iter().filter(useful).filter(|g| g.facet == Facet::Store) {
                (facet_group(shell, ask, group))
            }
            (price_group(ask, results))
            @for group in results.groups.iter().filter(useful).filter(|g| g.facet != Facet::Store) {
                (facet_group(shell, ask, group))
            }
        }
        div.sheet-foot {
            a.main-button href="#main" data-close { "Ver " (count(results.total, "resultado", "resultados")) }
        }
    }
}

fn facet_group(shell: &Shell, ask: &Ask, group: &FacetGroup) -> Html {
    // An active choice is never behind the fold.
    let split = group
        .choices
        .iter()
        .rposition(|choice| choice.chosen)
        .map_or(SHOWN, |last| SHOWN.max(last + 1));
    let (first, rest) = if group.choices.len() > split + 1 {
        group.choices.split_at(split)
    } else {
        (&group.choices[..], &[][..])
    };
    let name = group.facet.as_str();
    html! {
        section.facet aria-label=(facet_title(group.facet)) {
            h3 { (facet_title(group.facet)) }
            ul { @for choice in first { (choice_link(shell, ask, group.facet, choice)) } }
            @if !rest.is_empty() {
                details.more id=(format!("more-{name}")) {
                    summary { "Mais " (rest.len()) }
                    ul { @for choice in rest { (choice_link(shell, ask, group.facet, choice)) } }
                }
            }
        }
    }
}

fn choice_link(shell: &Shell, ask: &Ask, facet: Facet, choice: &FacetChoice) -> Html {
    let label = choice_name(shell, facet, &choice.value);
    html! {
        li {
            a.choice.on[choice.chosen] href=(ask.toggled(facet, &choice.value).href()) data-swap
                data-key=(format!("{}:{}", facet.as_str(), choice.value)) {
                i.box { }
                span { (label) }
                b { (choice.count) }
                @if choice.chosen { span.sr { " (ativo, tocar para tirar)" } }
            }
        }
    }
}

fn price_group(ask: &Ask, results: &Results) -> Html {
    let (min, max, message) = match &ask.price_problem {
        Some(problem) => (
            problem.min.clone(),
            problem.max.clone(),
            Some(&problem.message),
        ),
        None => (
            ask.refinement
                .min_price
                .as_ref()
                .map(price_text)
                .unwrap_or_default(),
            ask.refinement
                .max_price
                .as_ref()
                .map(price_text)
                .unwrap_or_default(),
            None,
        ),
    };
    html! {
        section.facet aria-label="Preço" {
            h3 { "Preço" }
            @if !results.bands.is_empty() {
                ul {
                    @for band in &results.bands {
                        @let chosen = ask.refinement.has_price() && ask.refinement.min_price == band.min && ask.refinement.max_price == band.max;
                        @let next = if chosen { ask.priced(None, None) } else { ask.priced(band.min.clone(), band.max.clone()) };
                        li {
                            a.choice.on[chosen] href=(next.href()) data-swap data-key=(format!("price:{}", next.href())) {
                                i.box.round { }
                                span {
                                    @match (&band.min, &band.max) {
                                        (None, Some(max)) => { "Até " (whole(max)) }
                                        (Some(min), Some(max)) => { (whole(min)) " a " (whole(max)) }
                                        (Some(min), None) => { "Acima de " (whole(min)) }
                                        (None, None) => { "Todos" }
                                    }
                                }
                                b { (band.count) }
                            }
                        }
                    }
                }
            }
            form.price-form method="get" action="/search" data-swap-form {
                @for (name, value) in ask.fields_besides_price() { input type="hidden" name=(name) value=(value); }
                label { span { "Mínimo" } input type="text" name="min" inputmode="decimal" value=(min) placeholder="R$" autocomplete="off" data-key="min"; }
                label { span { "Máximo" } input type="text" name="max" inputmode="decimal" value=(max) placeholder="R$" autocomplete="off" data-key="max"; }
                button.icon-button type="submit" aria-label="Aplicar faixa de preço" { (icon("check")) }
            }
            @if let Some(message) = message { p.problem role="alert" { (message) } }
        }
    }
}

/// A band is cut at round amounts; its lower edge is one cent above the cut.
fn whole(value: &shopper_domain::Money) -> String {
    let units = value.minor_units() / 100 * 100;
    shopper_domain::Money::new(value.currency().clone(), units)
        .map(|rounded| money(&rounded).trim_end_matches(",00").to_owned())
        .unwrap_or_else(|_| money(value))
}

fn chips(shell: &Shell, ask: &Ask) -> Html {
    if ask.refinement.is_empty() {
        return html! {};
    }
    let chip = |href: String, label: String| {
        html! {
            li { a.chip href=(href) data-swap { (label) (icon("close")) span.sr { " tirar filtro" } } }
        }
    };
    html! {
        ul.chips aria-label="Filtros ativos" {
            @for (facet, values) in &ask.refinement.chosen {
                @for value in values {
                    @let name = choice_name(shell, *facet, value);
                    @let label = if value == UNKNOWN || *facet == Facet::Shipping { format!("{}: {}", facet_title(*facet), name.to_lowercase()) } else { name };
                    (chip(ask.toggled(*facet, value).href(), label))
                }
            }
            @if ask.refinement.has_price() {
                (chip(ask.priced(None, None).href(), match (&ask.refinement.min_price, &ask.refinement.max_price) {
                    (Some(min), Some(max)) => format!("{} a {}", money(min), money(max)),
                    (Some(min), None) => format!("Desde {}", money(min)),
                    (None, Some(max)) => format!("Até {}", money(max)),
                    (None, None) => String::new(),
                }))
            }
            li { a.text-link href=(ask.cleared().href()) data-swap { "Limpar tudo" } }
        }
    }
}

fn phone_bar(ask: &Ask) -> Html {
    let active = ask.refinement.len();
    let order = ORDERS
        .iter()
        .find(|(order, ..)| *order == ask.order)
        .map_or("Ordenar", |(_, _, label)| *label);
    html! {
        nav.phone-bar.glass aria-label="Filtrar e ordenar" {
            a href="#filters" data-open="filters" { (icon("sliders")) "Filtrar" @if active > 0 { b.badge { (active) } } }
            a href="#sort" data-open="sort" { (icon("sort")) (order) }
        }
    }
}

// ---------------------------------------------------------------------------
// Stores and offers
// ---------------------------------------------------------------------------

pub fn store_state(state: SourceRunState) -> (&'static str, &'static str) {
    use SourceRunState::*;
    match state {
        Pending => ("wait", "Na fila"),
        Running => ("wait", "Buscando"),
        Ok => ("good", "Respondeu"),
        AuthRequired => ("bad", "Pede conta conectada"),
        AuthExpired => ("bad", "A conta conectada expirou"),
        ChallengeRequired => ("bad", "Pede uma verificação sua"),
        PolicyBlocked => ("bad", "Desativada ou sem permissão de coleta"),
        RateLimited => ("bad", "Limite de consultas atingido"),
        UpstreamTimeout => ("bad", "Não respondeu a tempo"),
        UpstreamUnavailable => ("bad", "Fora do ar"),
        SelectorDrift => ("bad", "Mudou de formato; o leitor precisa de ajuste"),
        InvalidPayload | InvalidListing => ("bad", "Resposta não entendida"),
        UnsupportedOperation => ("bad", "Não mostra o que tem para estas palavras"),
        UnsupportedFilter => ("bad", "Não oferece esta busca"),
        NotFoundConfirmed => ("good", "Nada encontrado"),
        Cancelled => ("bad", "Interrompida"),
        InternalError => ("bad", "Falha interna"),
    }
}

fn state_of(source: &SourceStatus) -> &'static str {
    if source.was_left_alone() {
        "Em pausa por até 15 minutos, depois de falhar três vezes"
    } else {
        store_state(source.status).1
    }
}

fn answered(source: &SourceStatus) -> bool {
    !matches!(
        source.status,
        SourceRunState::Pending | SourceRunState::Running
    )
}

/// What a page already shows of a search, so it is drawn again only when
/// another store answered.
pub fn answers(status: &SearchPage) -> String {
    let done = status
        .sources
        .iter()
        .filter(|source| answered(source))
        .count();
    let over = if status.status.is_terminal() {
        "-over"
    } else {
        ""
    };
    // A device tells its offers a screen at a time, long before it is done.
    let found: u32 = status.sources.iter().map(|source| source.count).sum();
    format!("{}-{done}-{found}{over}", status.search_id)
}

/// One thin line while the stores answer; each store on touch.
fn progress(shell: &Shell, ask: &Ask, results: &Results) -> Html {
    let sources = &results.status.sources;
    let done = sources.iter().filter(|source| answered(source)).count();
    let failed = sources
        .iter()
        .filter(|source| store_state(source.status).0 == "bad")
        .count();
    let running = !results.status.status.is_terminal();
    // Who failed first, then who has more to show.
    let mut listed: Vec<&SourceStatus> = sources.iter().collect();
    listed.sort_by_key(|source| {
        let failed = store_state(source.status).0 == "bad";
        (!failed, std::cmp::Reverse(source.count))
    });
    let other_words = results.status.excluded.get(exclusion::OTHER_WORDS);
    html! {
        div.stores {
            @if running { progress max=(sources.len().max(1)) value=(done) aria-label="Lojas que já responderam" {} }
            details #stores {
                summary {
                    span {
                        @if running {
                            (done) " de " (count(sources.len(), "loja respondeu", "lojas responderam"))
                        } @else {
                            (count(sources.len() - failed, "loja respondeu", "lojas responderam")) " " (ago(shell.now, results.started_at))
                            @if failed > 0 { " · " b.warn { (count(failed, "não respondeu", "não responderam")) } }
                        }
                    }
                }
                div.stores-pop.glass {
                    ul {
                        @for source in listed {
                            @let (tone, text) = (store_state(source.status).0, state_of(source));
                            li {
                                i.dot data-tone=(tone) {}
                                b { (shell.store(&source.source_id)) }
                                span {
                                    @if source.status == SourceRunState::Ok && source.count == 0 { "Nada encontrado" }
                                    @else if source.status == SourceRunState::Ok { (count(source.count as usize, "anúncio", "anúncios")) }
                                    @else { (text) }
                                }
                            }
                        }
                    }
                    @if let Some(left_out) = other_words {
                        p.muted { (count(*left_out as usize, "anúncio sem nenhuma das palavras ficou", "anúncios sem nenhuma das palavras ficaram")) " de fora." }
                    }
                    @if !running && !results.absent.is_empty() {
                        p.muted {
                            "Não consultadas: "
                            @for (at, store) in results.absent.iter().enumerate() {
                                @if at > 0 { ", " } (because(&store.name, why_absent(store.why)))
                            }
                            ". " a.text-link href="/sources" { "Escolher lojas" }
                        }
                    }
                    form method="post" action="/ui/search/renew" {
                        input type="hidden" name="_csrf" value=(shell.csrf);
                        input type="hidden" name="q" value=(ask.query);
                        input type="hidden" name="back" value=(ask.at_page(1).href());
                        button.quiet-button type="submit" { (icon("again")) "Buscar de novo nas lojas" }
                    }
                }
            }
        }
    }
}

/// Stores named on the page before the rest is only counted; all of them are
/// in the list that opens above.
const NAMED: usize = 4;

/// The first of a list of stores, and how many more there are.
fn listed(stores: &[String]) -> String {
    if stores.len() <= NAMED + 1 {
        stores.join(", ")
    } else {
        format!(
            "{} e mais {}",
            stores[..NAMED].join(", "),
            stores.len() - NAMED
        )
    }
}

fn because(name: &str, reason: &str) -> String {
    let mut letters = reason.chars();
    let first = letters.next().map(|c| c.to_lowercase().to_string());
    format!("{name} ({}{})", first.unwrap_or_default(), letters.as_str())
}

fn why_absent(why: AbsentWhy) -> &'static str {
    match why {
        AbsentWhy::Connect(connection) => connection.missing().unwrap_or("ligada depois da busca"),
        AbsentWhy::NotAuthorized => "leitura não autorizada pela loja",
        AbsentWhy::SwitchedOff => "desligada",
        AbsentWhy::NotAskedYet => "ligada depois da busca",
    }
}

/// One line: who answered, who did not and why, and who was not asked.
fn who_answered(shell: &Shell, ask: &Ask, results: &Results) -> Html {
    if !results.status.status.is_terminal() {
        return html! {};
    }
    let (good, bad): (Vec<&SourceStatus>, Vec<&SourceStatus>) = results
        .status
        .sources
        .iter()
        .partition(|source| store_state(source.status).0 == "good");
    let good: Vec<String> = good.iter().map(|s| shell.store(&s.source_id)).collect();
    let failed: Vec<String> = bad
        .iter()
        .map(|s| because(&shell.store(&s.source_id), state_of(s)))
        .collect();
    // The ones a person turned off are a number, not news.
    let (off, missing): (Vec<_>, Vec<_>) = results
        .absent
        .iter()
        .partition(|store| store.why == AbsentWhy::SwitchedOff);
    let mut absent: Vec<String> = missing
        .iter()
        .map(|store| because(&store.name, why_absent(store.why)))
        .collect();
    if absent.len() > NAMED {
        absent = vec![listed(&absent)];
    }
    if !off.is_empty() {
        absent.push(count(off.len(), "desligada", "desligadas"));
    }
    // A store that can be connected and brought nothing has its way in here.
    let without = results.connectable.iter().filter_map(|id| {
        let ended = |s: &&SourceStatus| {
            matches!(
                s.status,
                SourceRunState::AuthRequired | SourceRunState::AuthExpired
            )
        };
        let failed = bad.iter().find(|s| s.source_id == *id).map(ended);
        let absent = results.absent.iter().find(|store| store.source_id == *id);
        failed
            .or_else(|| absent.map(|store| matches!(store.why, AbsentWhy::Connect(_))))
            .map(|connects| (id, connects))
    });
    html! {
        div.who {
            p {
                @if !good.is_empty() && good.len() <= NAMED { "Responderam: " (listed(&good)) ". " }
                @if !failed.is_empty() { "Não responderam: " (listed(&failed)) ". " }
                @if !absent.is_empty() { "Não consultadas: " (absent.join(", ")) "." }
            }
            @for (id, connects) in without {
                @let name = shell.store(id);
                @if connects { (connect::button(id, &name)) }
                @if let Some(there) = connect::search_there(id.as_str(), &ask.query) {
                    a.text-link href=(there) target="_blank" rel="noopener noreferrer" { "Ver no " (name) }
                }
            }
        }
    }
}

fn body(shell: &Shell, ask: &Ask, results: &Results) -> Html {
    let state = results.status.status;
    let back = ask.href();
    html! {
        @if !results.cards.is_empty() {
            ul.offers.as-list[ask.list] {
                @for (index, product) in results.cards.iter().enumerate() {
                    li {
                        (offer(&product.best, shell, &back, index < 6))
                        @if !product.others.is_empty() { (others(shell, product)) }
                    }
                }
            }
            (pager(ask, results))
            @if results.page == results.pages && results.part_of_words > 0 && !ask.refinement.part_of_words && state.is_terminal() {
                p.more-words {
                    a.quiet-button href=(ask.with_part_of_words(true).href()) data-swap {
                        "Ver mais " (count(results.part_of_words, "anúncio", "anúncios")) " com parte das palavras"
                    }
                }
            }
        } @else if !state.is_terminal() {
            ul.offers.waiting aria-hidden="true" { @for _ in 0..8 { li { article.offer { div.plate {} div.offer-body { i {} i {} i {} } } } } }
        } @else if results.collected > 0 {
            div.nothing {
                h2 { "Nenhum anúncio com estes filtros" }
                p { "A busca tem " (count(results.collected, "anúncio", "anúncios")) ". Tire um filtro para ver mais." }
                a.main-button href=(ask.cleared().href()) data-swap { "Limpar filtros" }
            }
        } @else if state == SearchState::Failed {
            div.nothing role="alert" {
                h2 { "Nenhuma loja respondeu" }
                p { "Isto não quer dizer que não há anúncios. Veja acima o que houve em cada loja e busque de novo em um minuto." }
            }
        } @else {
            div.nothing {
                h2 { "Nenhum anúncio encontrado" }
                p { "As lojas que responderam não têm anúncio para “" (ask.query) "”. Tente menos palavras ou outro nome do produto." }
            }
        }
    }
}

/// The other offers of the same product, folded under the best one.
fn others(shell: &Shell, product: &Together) -> Html {
    let stores: std::collections::BTreeSet<_> =
        product.others.iter().map(|card| &card.source_id).collect();
    html! {
        details.others id=(format!("others-{}", product.best.listing_id)) {
            summary {
                "Mais " (count(product.others.len(), "oferta", "ofertas")) " deste produto em " (count(stores.len(), "loja", "lojas"))
            }
            ul {
                @for card in &product.others {
                    li {
                        a href=(format!("/listings/{}", card.listing_id)) {
                            span { (shell.store(&card.source_id)) }
                            b { (money_or_unknown(card.price.as_ref())) }
                        }
                    }
                }
            }
        }
    }
}

fn pager(ask: &Ask, results: &Results) -> Html {
    if results.pages < 2 {
        return html! {};
    }
    let around = results.page.saturating_sub(2).max(1)..=(results.page + 2).min(results.pages);
    html! {
        nav.pager aria-label="Páginas" {
            @if results.page > 1 { a href=(ask.at_page(results.page - 1).href()) data-swap="top" rel="prev" { "Anterior" } }
            @for n in around {
                a.number href=(ask.at_page(n).href()) data-swap="top" aria-current=[(n == results.page).then_some("page")] { (n) }
            }
            @if results.page < results.pages { a href=(ask.at_page(results.page + 1).href()) data-swap="top" rel="next" { "Próxima" } }
        }
    }
}

/// A category without words yet: what to look for in it.
pub fn start(shell: &Shell, ask: &Ask, stores: &[String]) -> Html {
    let tags: Vec<&String> = ask
        .refinement
        .chosen
        .get(&Facet::Tag)
        .into_iter()
        .flatten()
        .collect();
    let title = tags
        .iter()
        .map(|tag| tag.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    layout(
        &Frame {
            title: if title.is_empty() { "Buscar" } else { &title },
            active: "search",
            ..Default::default()
        },
        shell,
        html! {
            section.hero.glass {
                h1 { @if title.is_empty() { "O que você procura?" } @else { "O que você procura em " (title) "?" } }
                (search_box("", shell, "q2", Some(ask)))
                @if !stores.is_empty() {
                    p.muted { "Lojas: " (stores.join(", ")) }
                }
            }
        },
    )
}
