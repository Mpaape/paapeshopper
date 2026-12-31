//! One offer: photos, the price block that stays in sight, how the price
//! moved, the same title in other stores, the seller and where it all came
//! from.

use maud::{html, Html};
use shopper_domain::ports::Collection;
use shopper_domain::search::{ListingCard, ListingDetail};
use shopper_domain::{Condition, Money, Offer, ValidatedUrl};
use shopper_engine::devices::only_searches;
use shopper_engine::sellers::SellerView;

use crate::ask::Ask;
use crate::devices::{link_form, photo_src};
use crate::shell::{
    ago, availability_name, condition_name, count, date, heart, icon, layout, local_time, money,
    money_or_unknown, offer_card, place_name, price_lines, Frame, Shell,
};

pub struct OfferPage<'a> {
    pub detail: &'a ListingDetail,
    pub prices: &'a [Offer],
    pub collections: &'a [Collection],
    pub elsewhere: &'a [ListingCard],
    pub seller: Option<&'a SellerView>,
    /// The results the person came from.
    pub back: Option<&'a str>,
    /// The store lets one listing be read by itself.
    pub followed: bool,
    /// Read in an application by a device of the person.
    pub by_device: bool,
    /// What became of reading its link there.
    pub link: Option<&'a str>,
}

pub fn page(shell: &Shell, offer: &OfferPage<'_>) -> Html {
    let card = &offer.detail.card;
    let here = format!("/listings/{}", card.listing_id);
    let photos: Vec<&ValidatedUrl> = card
        .image_url
        .iter()
        .chain(offer.detail.gallery.iter())
        .fold(Vec::new(), |mut photos, url| {
            if !photos.contains(&url) {
                photos.push(url);
            }
            photos
        });
    layout(
        &Frame {
            title: &card.title,
            active: "offer",
            ..Default::default()
        },
        shell,
        html! {
            nav.crumbs {
                @if let Some(back) = offer.back { a.text-link href=(back) { (icon("back")) "Voltar aos resultados" } }
                @else { a.text-link href="/" { (icon("back")) "Início" } }
                @if let Some(category) = &card.category { span { (category) } }
            }
            @if card.stale {
                p.notice { "A loja não respondeu na última conferência. Este é o último dado conhecido, de " (ago(shell.now, card.observed_at)) "." }
            }
            div.offer-page {
                div.offer-main {
                    (gallery(&photos))
                    (seller(shell, card, offer.seller, &here))
                    (elsewhere(shell, offer.elsewhere, card, &here))
                    (history(shell, offer.prices))
                    (description(offer.detail))
                    (origin(offer.detail))
                }
                aside.buy.glass aria-label="Preço e ações" { (buy(shell, offer, &here)) }
            }
            div.buy-bar.glass {
                span { b { (money_or_unknown(card.price.as_ref())) } small { (shell.store(&card.source_id)) } }
                (open_link(if only_searches(card) { "Procurar na loja" } else { "Ver na loja" }, card))
            }
        },
    )
}

fn gallery(photos: &[&ValidatedUrl]) -> Html {
    html! {
        section.gallery aria-label="Fotos" {
            div.track #photos {
                @for (index, photo) in photos.iter().enumerate() {
                    div.plate id=(format!("photo-{}", index + 1)) {
                        img src=(photo_src(photo)) alt=(format!("Foto {}", index + 1)) decoding="async" referrerpolicy="no-referrer";
                        span.no-photo { (icon("photo")) "Foto indisponível" }
                    }
                }
                @if photos.is_empty() { div.plate { span.no-photo { (icon("photo")) "A loja não informou foto" } } }
            }
            @if photos.len() > 1 {
                nav.thumbs aria-label="Escolher foto" {
                    @for (index, photo) in photos.iter().enumerate() {
                        a.plate href=(format!("#photo-{}", index + 1)) data-photo=(index) aria-label=(format!("Foto {}", index + 1)) {
                            img src=(photo_src(photo)) alt="" loading="lazy" referrerpolicy="no-referrer";
                        }
                    }
                }
            }
        }
    }
}

fn open_link(label: &str, card: &ListingCard) -> Html {
    html! {
        a.main-button href=(card.url.as_str()) rel="noopener noreferrer nofollow" target="_blank" {
            (label) (icon("open"))
        }
    }
}

fn buy(shell: &Shell, offer: &OfferPage<'_>, here: &str) -> Html {
    let card = &offer.detail.card;
    let fact = |label: &str, value: Option<String>| {
        html! {
            div { dt { (label) } dd.quiet[value.is_none()] { (value.unwrap_or_else(|| "Não informado pela loja".to_owned())) } }
        }
    };
    html! {
        div.buy-head {
            h1 { (card.title) }
            (heart(shell, &card.listing_id, &card.title, here))
        }
        (price_lines(card))
        dl.stated {
            (fact("Condição", (card.condition != Condition::Unknown).then(|| condition_name(card.condition.as_str()).to_owned())))
            (fact("Frete", card.shipping.as_ref().map(|shipping| shipping.label.clone())))
            (fact("Disponibilidade", (card.availability != shopper_domain::Availability::Unknown).then(|| availability_name(card.availability.as_str()).to_owned())))
            (fact("Localização", place_name(card)))
        }
        (open_link(&format!("{} {}", if only_searches(card) { "Procurar em" } else { "Ver em" }, shell.store(&card.source_id)), card))
        p.seen { "Visto " (ago(shell.now, card.observed_at)) " em " (shell.store(&card.source_id)) @if offer.by_device { ", por um aparelho seu" } }
        @if offer.by_device { (link_form(shell, &card.listing_id, only_searches(card), offer.link)) }
        @if offer.followed {
            details.act id="watch" {
                summary { (icon("bell")) "Monitorar preço" }
                form.fields method="post" action="/ui/watches" {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="kind" value="listing";
                    input type="hidden" name="listing_id" value=(card.listing_id);
                    label { span { "Avisar quando" } select name="rule" {
                        option value="price_below" selected { "O preço ficar abaixo de um valor" }
                        option value="price_dropped" { "O preço cair" }
                        option value="lowest_price" { "For o menor preço já visto" }
                        option value="back_in_stock" { "Voltar ao estoque" }
                    } }
                    label data-for="price_below" { span { "Valor" } input type="text" name="target" inputmode="decimal" placeholder="R$ 250,00"; }
                    label data-for="price_dropped" { span { "Quanto" } select name="percent" {
                        @for percent in [5, 10, 15, 20, 30, 50] { option value=(percent) selected[percent == 10] { (percent) "% ou mais" } }
                    } }
                    label { span { "Conferir a cada" } (interval_select()) }
                    button.quiet-button type="submit" { "Criar monitor" }
                }
            }
        } @else if !offer.by_device {
            p.muted { "Esta loja só responde a buscas: um anúncio dela não pode ser conferido sozinho. Para acompanhar o preço, use “Avisar novidades” em uma busca." }
        }
        @if !offer.collections.is_empty() {
            details.act id="collect" {
                summary { (icon("star")) "Salvar em uma coleção" }
                form.fields method="post" action="/ui/favorites" {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="listing_id" value=(card.listing_id);
                    input type="hidden" name="action" value="add";
                    input type="hidden" name="back" value=(here);
                    label { span { "Coleção" } select name="collection_id" { @for collection in offer.collections { option value=(collection.id) { (collection.title) } } } }
                    button.quiet-button type="submit" { "Salvar" }
                }
            }
        }
        @if offer.followed {
            form method="post" action=(format!("/ui/listings/{}/refresh", card.listing_id)) {
                input type="hidden" name="_csrf" value=(shell.csrf);
                button.quiet-button.wide type="submit" { (icon("again")) "Conferir na loja agora" }
            }
        }
    }
}

pub fn interval_select() -> Html {
    html! {
        select name="interval_seconds" {
            option value="900" { "15 min" }
            option value="1800" { "30 min" }
            option value="3600" selected { "1 hora" }
            option value="21600" { "6 horas" }
            option value="86400" { "1 dia" }
        }
    }
}

fn seller(shell: &Shell, card: &ListingCard, view: Option<&SellerView>, here: &str) -> Html {
    let name = card
        .seller
        .as_ref()
        .and_then(|seller| seller.name.as_deref());
    let others = view.map_or(&[][..], |view| &view.other_offers);
    let official = view.and_then(|view| view.official_store.as_deref());
    html! {
        section.block #seller {
            h2 { "Vendedor" }
            p.seller {
                (icon("store"))
                span {
                    @match name {
                        Some(name) => b { (name) },
                        None => b.quiet { "Não informado pela loja" },
                    }
                    @if let Some(official) = official { small { "Loja oficial " (official) } }
                    small { "Anunciado em " (shell.store(&card.source_id)) @if let Some(place) = place_name(card) { ", " (place) } }
                }
            }
            p.muted { "A loja não informou reputação, vendas nem há quanto tempo o vendedor está nela." }
            @if !others.is_empty() {
                h3 { "Outros anúncios do mesmo vendedor nas suas buscas recentes" }
                ul.rail.offers { @for other in others { (offer_card(other, shell, here, false)) } }
            }
        }
    }
}

/// How the price of another offer stands beside this one, when both are
/// stated in the same currency and mean the same thing. Anything else is not
/// compared: a price in instalments is no cheaper than one in full.
fn beside(card: &ListingCard, other: &ListingCard) -> Option<String> {
    let (mine, theirs) = (card.price.as_ref()?, other.price.as_ref()?);
    if mine.currency() != theirs.currency() || card.price_kind != other.price_kind {
        return None;
    }
    let gap = theirs.minor_units().checked_sub(mine.minor_units())?;
    if gap == 0 {
        return Some("Mesmo preço deste anúncio".to_owned());
    }
    let amount = Money::new(mine.currency().clone(), gap.checked_abs()?).ok()?;
    Some(format!(
        "{} {} que este",
        money(&amount),
        if gap < 0 { "a menos" } else { "a mais" }
    ))
}

/// The title is all that is compared, and the page says so: nothing here
/// knows that two offers are one product.
fn elsewhere(shell: &Shell, others: &[ListingCard], card: &ListingCard, here: &str) -> Html {
    html! {
        section.block #elsewhere {
            h2 { "O mesmo título em outras lojas" }
            @if others.is_empty() {
                p.muted { "Nenhum anúncio com este mesmo título nas suas buscas recentes." }
            } @else {
                p.muted {
                    (count(others.len(), "anúncio", "anúncios")) " com este mesmo título nas suas buscas recentes, do menor preço para o maior. "
                    "Título igual não garante produto igual: confira a condição e a descrição de cada um."
                }
                ul.rail.offers {
                    @for other in others {
                        li.reasoned {
                            @match beside(card, other) {
                                Some(gap) => p.reason { (icon("sort")) (gap) },
                                None => p.reason.quiet { "Preço não comparável" },
                            }
                            (crate::shell::offer(other, shell, here, false))
                        }
                    }
                }
            }
            a.quiet-button href=(Ask::new(&card.title).href()) { (icon("search")) "Buscar este título em todas as lojas" }
        }
    }
}

// ---------------------------------------------------------------------------
// Price history
// ---------------------------------------------------------------------------

/// The prices that can stand on one line: same currency and same kind as the
/// latest one.
fn comparable(prices: &[Offer]) -> Vec<&Offer> {
    let Some(last) = prices.last() else {
        return Vec::new();
    };
    prices
        .iter()
        .filter(|offer| offer.currency == last.currency && offer.price_kind == last.price_kind)
        .collect()
}

fn history(shell: &Shell, prices: &[Offer]) -> Html {
    let line = comparable(prices);
    let low = line.iter().min_by_key(|offer| offer.minor_units);
    let high = line.iter().max_by_key(|offer| offer.minor_units);
    html! {
        section.block {
            h2 { "Histórico de preço" }
            @if prices.is_empty() {
                p.muted { "Nenhum preço registrado." }
            } @else {
                @if let (Some(low), Some(high)) = (low, high) {
                    @if line.len() > 1 {
                        div.range {
                            p { small { "Menor visto" } b { (offer_money(low)) } small { (date(low.observed_at)) } }
                            p { small { "Maior visto" } b { (offer_money(high)) } small { (date(high.observed_at)) } }
                        }
                        (chart(&line))
                    } @else {
                        p.muted { "Um preço registrado, visto " (ago(shell.now, low.observed_at)) ". O gráfico aparece a partir do segundo registro." }
                    }
                }
                details.more {
                    summary { "Todos os registros" }
                    div.scroll {
                        table.data {
                            thead { tr { th { "Visto em" } th { "Preço" } th { "Tipo" } } }
                            tbody { @for offer in prices.iter().rev() { tr { td data-label="Visto em" { (local_time(Some(offer.observed_at))) } td data-label="Preço" { (offer_money(offer)) } td data-label="Tipo" { (kind_name(offer)) } } } }
                        }
                    }
                }
            }
        }
    }
}

fn offer_money(offer: &Offer) -> String {
    Money::new(offer.currency.clone(), offer.minor_units)
        .map(|value| money(&value))
        .unwrap_or_default()
}

fn kind_name(offer: &Offer) -> &'static str {
    use shopper_domain::PriceKind::*;
    match offer.price_kind {
        Fixed => "Fixo",
        Pix => "Pix",
        Card => "Cartão",
        From => "A partir de",
        Bid => "Lance",
        Installment => "Parcela",
        Coupon => "Com cupom",
        Negotiable => "Negociável",
        Unknown => "Não informado",
    }
}

const W: i64 = 640;
const H: i64 = 160;
const EDGE: i64 = 12;

/// A step line: a price holds until the next one was seen.
fn chart(line: &[&Offer]) -> Html {
    let (first, last) = (line[0], line[line.len() - 1]);
    let span = (last.observed_at - first.observed_at)
        .whole_seconds()
        .max(1);
    let low = line
        .iter()
        .map(|offer| offer.minor_units)
        .min()
        .unwrap_or(0);
    let high = line
        .iter()
        .map(|offer| offer.minor_units)
        .max()
        .unwrap_or(0);
    let x = |offer: &Offer| {
        EDGE + (offer.observed_at - first.observed_at).whole_seconds() * (W - 2 * EDGE) / span
    };
    let y = |offer: &Offer| match high - low {
        0 => H / 2,
        range => {
            H - EDGE
                - i64::try_from(
                    i128::from(offer.minor_units - low) * i128::from(H - 2 * EDGE)
                        / i128::from(range),
                )
                .unwrap_or(0)
        }
    };
    // Within one day the hour is what tells the ends apart.
    let one_day = first.observed_at.date() == last.observed_at.date();
    let when = |offer: &Offer| {
        if one_day {
            local_time(Some(offer.observed_at))
        } else {
            html! { (date(offer.observed_at)) }
        }
    };
    let mut path = format!("M{} {}", x(first), y(first));
    for offer in &line[1..] {
        path.push_str(&format!("H{}V{}", x(offer), y(offer)));
    }
    html! {
        figure.chart {
            svg viewBox=(format!("0 0 {W} {H}")) role="img" aria-label=(format!("Preço de {} a {}", date(first.observed_at), date(last.observed_at))) {
                path.grid d=(format!("M{EDGE} {}H{}M{EDGE} {}H{}", H - EDGE, W - EDGE, EDGE, W - EDGE)) {}
                path.area d=(format!("{path}V{H}H{}Z", x(first))) {}
                path.line d=(path) {}
                @for (index, offer) in line.iter().enumerate() {
                    @let changed = index == 0 || index + 1 == line.len() || line[index - 1].minor_units != offer.minor_units;
                    @if changed {
                        g.point {
                            title { (offer_money(offer)) " em " (date(offer.observed_at)) }
                            circle.hit cx=(x(offer)) cy=(y(offer)) r="14" {}
                            circle cx=(x(offer)) cy=(y(offer)) r="4.5" {}
                        }
                    }
                }
            }
            figcaption { span { (when(first)) } span { (when(last)) } }
        }
    }
}

// ---------------------------------------------------------------------------
// What the store wrote, and where each field came from
// ---------------------------------------------------------------------------

fn description(detail: &ListingDetail) -> Html {
    html! {
        section.block {
            h2 { "Descrição" }
            @match &detail.description {
                Some(text) => p.description { (text) },
                None => p.muted { "A loja não informou descrição." },
            }
            @if !detail.attributes.is_empty() {
                h2 { "Características" }
                dl.stated.two { @for (key, value) in &detail.attributes { div { dt { (key) } dd { (value) } } } }
            }
        }
    }
}

fn origin(detail: &ListingDetail) -> Html {
    html! {
        details.block.act {
            summary { "De onde veio cada campo" }
            @if detail.provenance.is_empty() {
                p.muted { "Sem registro." }
            } @else {
                div.scroll {
                    table.data {
                        thead { tr { th { "Campo" } th { "Lido em" } th { "Texto original" } th { "Leitor" } } }
                        tbody {
                            @for item in &detail.provenance {
                                tr {
                                    td { (item.field) }
                                    td { code { (item.path.as_deref().unwrap_or("—")) } }
                                    td { (item.raw.as_deref().unwrap_or("—")) }
                                    td { (item.extractor_version) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
