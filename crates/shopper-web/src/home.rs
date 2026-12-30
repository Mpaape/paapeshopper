//! The first page: shelves of what the app already knows about the person.
//! A shelf with nothing is not drawn; with none, the page leads to the search.

use maud::{html, Html};
use shopper_domain::ports::{AlertView, FavoriteView, PriceDrop};
use shopper_engine::storefront::{Absent, PastSearch};

use crate::ask::Ask;
use crate::connect;
use crate::pages::alert_reason;
use crate::shell::{
    ago, count, department_href, icon, layout, money, offer, offer_card, search_box, Frame, Shell,
};

pub struct Shelves {
    pub past: Vec<PastSearch>,
    pub alerts: Vec<AlertView>,
    pub drops: Vec<PriceDrop>,
    pub favorites: Vec<FavoriteView>,
    /// Each category with the stores of it that can be searched.
    pub stores: Vec<(String, Vec<String>)>,
    /// Stores that can be searched now.
    pub searchable: usize,
    /// Stores that take no part in the searches.
    pub absent: Vec<Absent>,
    /// Synthetic test origins that are loaded.
    pub fixtures: Vec<String>,
}

pub fn page(shell: &Shell, shelves: &Shelves) -> Html {
    let first_visit = shelves.past.is_empty()
        && shelves.alerts.is_empty()
        && shelves.drops.is_empty()
        && shelves.favorites.is_empty();
    layout(
        &Frame {
            title: "Início",
            active: "home",
            ..Default::default()
        },
        shell,
        html! {
            @if first_visit { (welcome(shell, shelves)) }
            (connect::missing(&shelves.absent))
            (past(shell, &shelves.past))
            (found(shell, &shelves.alerts))
            (drops(shell, &shelves.drops))
            (favorites(shell, &shelves.favorites))
            (stores(&shelves.stores))
            @if !shelves.fixtures.is_empty() {
                p.muted.footnote { "Origens de teste carregadas, com anúncios inventados: " (shelves.fixtures.join(", ")) "." }
            }
        },
    )
}

fn welcome(shell: &Shell, shelves: &Shelves) -> Html {
    html! {
        section.hero.glass {
            h1 { "O que você procura?" }
            @if shelves.searchable == 0 {
                p { "Nenhuma loja está ativa para busca. " a href="/sources" { "Ativar lojas" } }
            } @else {
                p { "Uma busca, " (count(shelves.searchable, "loja", "lojas")) ", com preço, condição e frete lado a lado." }
                (search_box("", shell, "q2", None))
            }
        }
    }
}

fn shelf(id: &str, title: &str, more: Option<(&str, &str)>, body: Html) -> Html {
    html! {
        section.shelf aria-labelledby=(id) {
            div.shelf-head {
                h2 id=(id) { (title) }
                @if let Some((href, label)) = more { a.text-link href=(href) { (label) } }
            }
            (body)
        }
    }
}

fn past(shell: &Shell, past: &[PastSearch]) -> Html {
    if past.is_empty() {
        return html! {};
    }
    shelf(
        "past",
        "Continue procurando",
        None,
        html! {
            ul.rail {
                @for search in past {
                    li.past {
                        a.glass href=(Ask::new(&search.query).href()) {
                            div.mosaic data-photos=(search.photos.len()) {
                                @for photo in &search.photos {
                                    span.plate { img src=(crate::devices::photo_src(photo)) alt="" loading="lazy" decoding="async" referrerpolicy="no-referrer"; }
                                }
                                @if search.photos.is_empty() { span.plate.empty { (icon("search")) } }
                            }
                            b { (search.query) }
                            span { (count(search.found, "anúncio", "anúncios")) " · " (ago(shell.now, search.at)) }
                        }
                    }
                }
            }
        },
    )
}

fn found(shell: &Shell, alerts: &[AlertView]) -> Html {
    if alerts.is_empty() {
        return html! {};
    }
    shelf(
        "found",
        "Os monitores encontraram",
        Some(("/alerts", "Todos os alertas")),
        html! {
            ul.rail.offers {
                @for alert in alerts {
                    @if let Some(card) = &alert.card {
                        li.reasoned {
                            p.reason { (icon("bell")) (alert_reason(&alert.occurrence.event_kind)) " · " (ago(shell.now, alert.occurrence.created_at)) }
                            (offer(card, shell, "/", false))
                        }
                    }
                }
            }
        },
    )
}

fn drops(shell: &Shell, drops: &[PriceDrop]) -> Html {
    if drops.is_empty() {
        return html! {};
    }
    shelf(
        "drops",
        "Baixaram de preço",
        None,
        html! {
            ul.rail.offers {
                @for drop in drops {
                    li.reasoned {
                        p.reason { (icon("pulse")) "Era " (money(&drop.before)) ", visto " (ago(shell.now, drop.before_at)) }
                        (offer(&drop.card, shell, "/", false))
                    }
                }
            }
        },
    )
}

fn favorites(shell: &Shell, favorites: &[FavoriteView]) -> Html {
    if favorites.is_empty() {
        return html! {};
    }
    shelf(
        "favorites",
        "Favoritos",
        Some(("/favorites", "Ver todos")),
        html! {
            ul.rail.offers {
                @for view in favorites {
                    @if let Some(card) = &view.card { (offer_card(card, shell, "/", false)) }
                }
            }
        },
    )
}

fn stores(stores: &[(String, Vec<String>)]) -> Html {
    if stores.is_empty() {
        return html! {};
    }
    shelf(
        "stores",
        "Lojas por categoria",
        Some(("/sources", "Todas as lojas")),
        html! {
            ul.departments {
                @for (tag, names) in stores {
                    li { a.glass href=(department_href(tag, "")) { b { (tag) } span { (names.join(", ")) } } }
                }
            }
        },
    )
}
