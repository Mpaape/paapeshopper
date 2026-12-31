//! The frame of every page (header, search, menus, theme) and the small
//! pieces the pages share. Drawn from data the app has; a count that could
//! not be read is not shown as zero.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use maud::{html, Html, DOCTYPE};
use sha2::{Digest, Sha256};
use shopper_domain::auth::Principal;
use shopper_domain::search::ListingCard;
use shopper_domain::{ListingId, Money, PriceKind, SourceId};
use time::OffsetDateTime;

use crate::ask::Ask;

pub const APP_JS: &str = include_str!("../static/app.js");
pub const THEME_CSS: &str = include_str!("../static/theme.css");
pub const APP_CSS: &str = include_str!("../static/style.css");
pub const FONT: &[u8] = include_bytes!("../static/archivo.woff2");
pub const FONT_LICENSE: &str = include_str!("../static/archivo-OFL.txt");

/// The themes of `static/theme.css`: the key in the page, the name read and
/// whether its ground is light. The first one is the default.
pub const THEMES: [(&str, &str, bool); 12] = [
    ("cyberpunk", "Cyberpunk", false),
    ("claro", "Claro", true),
    ("oceano", "Oceano", false),
    ("aurora", "Aurora", false),
    ("rubi", "Rubi", false),
    ("grafite", "Grafite", false),
    ("ametista", "Ametista", false),
    ("ambar", "Âmbar", false),
    ("meianoite", "Meia-noite", false),
    ("poente", "Poente", false),
    ("gelo", "Gelo", true),
    ("areia", "Areia", true),
];

pub fn known_theme(key: &str) -> Option<&'static str> {
    THEMES
        .iter()
        .map(|(known, ..)| *known)
        .find(|known| *known == key)
}

/// `light` or `dark`, for the parts the browser draws itself.
fn color_scheme(theme: &str) -> &'static str {
    let light = THEMES.iter().any(|(key, _, light)| *key == theme && *light);
    if light {
        "light"
    } else {
        "dark"
    }
}

/// Changes with the files, so that a browser keeps them until they change.
pub fn assets_version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        let mut hash = Sha256::new();
        for part in [APP_JS, THEME_CSS, APP_CSS] {
            hash.update(part.as_bytes());
        }
        hash.finalize()[..6]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    })
}

/// What the header needs, read once for each page.
pub struct Shell {
    pub principal: Principal,
    pub csrf: String,
    pub theme: &'static str,
    pub now: OffsetDateTime,
    pub unread: Option<u64>,
    /// Requests of agents that wait for this person; only for who may answer.
    pub waiting: Option<usize>,
    pub departments: Vec<String>,
    pub recent: Vec<String>,
    pub saved: Vec<(String, String)>,
    pub names: Vec<(SourceId, String)>,
    pub favorites: BTreeSet<ListingId>,
    /// The name paapeOS vouched for, when it did.
    pub vouched: Option<String>,
    pub paapeos_url: Option<String>,
}

impl Shell {
    pub fn store(&self, id: &SourceId) -> String {
        self.names
            .iter()
            .find(|(source, _)| source == id)
            .map_or_else(|| id.to_string(), |(_, name)| name.clone())
    }
}

/// The parts of the page around its body.
#[derive(Default)]
pub struct Frame<'a> {
    pub title: &'a str,
    pub active: &'a str,
    pub query: &'a str,
    /// Loads again by itself, only for who has no script.
    pub reload_without_script: bool,
}

pub fn layout(frame: &Frame<'_>, shell: &Shell, body: Html) -> Html {
    document(
        frame.title,
        shell.theme,
        frame.reload_without_script,
        html! {
            a.skip href="#main" { "Ir para o conteúdo" }
            (header(frame, shell))
            main #main { (body) }
            footer.site {
                "Preços, fotos e descrições são os que cada loja informa. O que a loja não informa aparece como não informado."
            }
        },
    )
}

/// A page for nobody in particular: signing in, an address that is not there.
pub fn bare(title: &str, body: Html) -> Html {
    document(
        title,
        THEMES[0].0,
        false,
        html! {
            main.bare #main {
                a.brand href="/" { (icon("bag")) span { "PaapeShopper" } }
                (body)
            }
        },
    )
}

fn document(title: &str, theme: &str, reload: bool, body: Html) -> Html {
    let version = assets_version();
    html! {
        (DOCTYPE)
        html lang="pt-BR" data-theme=(theme) {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover";
                meta name="color-scheme" content=(color_scheme(theme));
                title { (title) " · PaapeShopper" }
                link rel="preload" href="/static/archivo.woff2" as="font" type="font/woff2" crossorigin;
                link rel="stylesheet" href=(format!("/static/theme.css?v={version}"));
                link rel="stylesheet" href=(format!("/static/style.css?v={version}"));
                @if reload { noscript { meta http-equiv="refresh" content="3"; } }
                script src=(format!("/static/app.js?v={version}")) defer {}
            }
            body { (body) }
        }
    }
}

fn header(frame: &Frame<'_>, shell: &Shell) -> Html {
    let current = |key: &str| (frame.active == key).then_some("page");
    html! {
        header.top.glass {
            div.top-in {
                a.brand href="/" aria-current=[current("home")] { (icon("bag")) span { "PaapeShopper" } }
                (search_box(frame.query, shell, "q", None))
                nav.top-nav aria-label="Seções" {
                    @if !shell.departments.is_empty() {
                        details.menu name="top" {
                            summary { (icon("grid")) span { "Categorias" } }
                            div.pop.glass {
                                p.pop-title { "Categorias das lojas" }
                                div.pop-grid {
                                    @for tag in &shell.departments {
                                        a href=(department_href(tag, frame.query)) { (tag) }
                                    }
                                }
                            }
                        }
                    }
                    a href="/favorites" aria-current=[current("favorites")] { (icon("heart")) span { "Favoritos" } }
                    a href="/alerts" aria-current=[current("alerts")] {
                        (icon("bell")) span { "Alertas" }
                        @if let Some(unread) = shell.unread.filter(|n| *n > 0) {
                            b.badge { (unread) i.sr { " não lidos" } }
                        }
                    }
                    details.menu.end name="top" {
                        summary aria-label="Conta" {
                            (icon("person")) span { "Conta" }
                            @if let Some(waiting) = shell.waiting.filter(|n| *n > 0) {
                                b.badge { (waiting) i.sr { " pedidos esperam você" } }
                            }
                        }
                        div.pop.glass { (account_menu(shell, &current)) }
                    }
                }
            }
        }
    }
}

fn account_menu(shell: &Shell, current: &dyn Fn(&str) -> Option<&'static str>) -> Html {
    html! {
        p.pop-title {
            @match &shell.vouched {
                Some(name) => { (name) small { "Entrou pelo paapeOS" } }
                None => { (shell.principal.person_id) small { "Entrou com token pessoal" } }
            }
        }
        div.pop-list {
            @if let Some(waiting) = shell.waiting {
                a href="/requests" aria-current=[current("requests")] {
                    (icon("check")) "Pedidos" @if waiting > 0 { " (" (waiting) ")" }
                }
                a href="/limits" aria-current=[current("limits")] { (icon("sliders")) "Limites" }
                a href="/agents" aria-current=[current("agents")] { (icon("person")) "Agentes" }
            }
            @for (href, label, key, sign) in [
                ("/history", "Histórico", "history", "clock"),
                ("/monitors", "Monitores", "monitors", "pulse"),
                ("/sell", "Vender", "sell", "tag"),
                ("/sources", "Lojas", "sources", "store"),
                ("/sources#aparelhos", "Aparelhos", "devices", "phone"),
                ("/accounts", "Contas nas lojas", "accounts", "key"),
                ("/admin", "Administração", "admin", "sliders"),
            ] {
                a href=(href) aria-current=[current(key)] { (icon(sign)) (label) }
            }
        }
        form.themes method="post" action="/ui/theme" {
            input type="hidden" name="_csrf" value=(shell.csrf);
            p.pop-title { "Tema" }
            div.swatches {
                @for (key, name, light) in THEMES {
                    button.swatch type="submit" name="theme" value=(key) data-theme=(key)
                        data-scheme=(if light { "light" } else { "dark" })
                        aria-pressed=(if shell.theme == key { "true" } else { "false" }) {
                        i {} (name)
                    }
                }
            }
        }
        div.pop-list {
            @if let Some(url) = &shell.paapeos_url {
                a href=(url) { (icon("back")) "Voltar ao paapeOS" }
            }
            form method="post" action="/logout" {
                input type="hidden" name="_csrf" value=(shell.csrf);
                button type="submit" { (icon("exit")) "Sair" }
            }
        }
    }
}

/// One wide search. The suggestions are the person's own searches, as links
/// that work without a script.
pub fn search_box(query: &str, shell: &Shell, id: &str, within: Option<&Ask>) -> Html {
    html! {
        form.search role="search" method="get" action="/search" {
            input id=(id) type="search" name="q" value=(query) maxlength="256" required
                autocomplete="off" enterkeyhint="search" placeholder="Buscar em todas as lojas" aria-label="O que você procura";
            button type="submit" aria-label="Buscar" { (icon("search")) }
            @for (name, value) in within.map(Ask::fields_besides_price).unwrap_or_default() {
                @if name != "q" { input type="hidden" name=(name) value=(value); }
            }
            @if !shell.recent.is_empty() || !shell.saved.is_empty() {
                div.suggest.glass {
                    @if !shell.saved.is_empty() {
                        p.pop-title { "Buscas salvas" }
                        @for (title, href) in &shell.saved {
                            a href=(href) data-text=(title) { (icon("star")) (title) }
                        }
                    }
                    @if !shell.recent.is_empty() {
                        p.pop-title { "Você procurou" }
                        @for query in &shell.recent {
                            a href=(Ask::new(query).href()) data-text=(query) { (icon("clock")) (query) }
                        }
                    }
                }
            }
        }
    }
}

pub fn department_href(tag: &str, query: &str) -> String {
    Ask::new(query)
        .toggled(shopper_domain::facets::Facet::Tag, tag)
        .href()
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// `R$ 1.099,90`. Another currency keeps its code instead of the sign.
pub fn money(value: &Money) -> String {
    let code = value.currency().code();
    let text = value.format_localized("pt-BR");
    let amount = text
        .trim_start_matches("R$ ")
        .trim_end_matches(code)
        .trim_end();
    if code == "BRL" {
        format!("R$ {amount}")
    } else {
        format!("{code} {amount}")
    }
}

pub fn money_or_unknown(value: Option<&Money>) -> String {
    value.map_or_else(|| "Preço não informado".to_owned(), money)
}

/// The price as it is read first: the whole part large, the cents small.
pub fn price_figure(value: Option<&Money>) -> Html {
    let Some(value) = value else {
        return html! { p.price.none { "Preço não informado" } };
    };
    let text = money(value);
    let (sign, amount) = text.split_once(' ').unwrap_or(("", &text));
    let (whole, cents) = amount.split_once(',').unwrap_or((amount, ""));
    html! {
        p.price {
            span aria-hidden="true" {
                small { (sign) } " " (whole)
                @if !cents.is_empty() { sup { (cents) } }
            }
            span.sr { (text) }
        }
    }
}

pub fn price_note(card: &ListingCard) -> Option<&'static str> {
    match card.price_kind {
        PriceKind::Pix => Some("no Pix"),
        PriceKind::Card => Some("no cartão"),
        PriceKind::From => Some("a partir de"),
        PriceKind::Bid => Some("lance atual"),
        PriceKind::Installment => Some("valor da parcela"),
        PriceKind::Coupon => Some("com cupom"),
        PriceKind::Negotiable => Some("negociável"),
        PriceKind::Fixed | PriceKind::Unknown => None,
    }
}

pub fn condition_name(value: &str) -> &'static str {
    match value {
        "new" => "Novo",
        "used" => "Usado",
        "refurbished" => "Recondicionado",
        "for_parts" => "Para peças",
        _ => "Não informada",
    }
}

pub fn availability_name(value: &str) -> &'static str {
    match value {
        "available" => "Disponível",
        "out_of_stock" => "Sem estoque",
        "removed" => "Removido",
        "sold" => "Vendido",
        "expired" => "Encerrado",
        _ => "Não informada",
    }
}

pub fn place_name(card: &ListingCard) -> Option<String> {
    let place = card.location.as_ref()?;
    let parts: Vec<&str> = [place.city.as_deref(), place.state.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// `há 3 h`; older than a month, the date.
pub fn ago(now: OffsetDateTime, at: OffsetDateTime) -> String {
    let minutes = (now - at).whole_minutes();
    match minutes {
        ..=0 => "agora".to_owned(),
        1..=59 => format!("há {minutes} min"),
        60..=1439 => format!("há {} h", minutes / 60),
        1440..=2879 => "ontem".to_owned(),
        2880..=43199 => format!("há {} dias", minutes / 1440),
        _ => date(at),
    }
}

/// `em 40 min`: how long until something is due. The server does not know
/// the clock of who reads, so a wait says more than an hour in UTC.
pub fn until(now: OffsetDateTime, at: OffsetDateTime) -> String {
    let minutes = (at - now).whole_minutes();
    match minutes {
        ..=0 => "em instantes".to_owned(),
        1..=59 => format!("em {minutes} min"),
        60..=1439 => format!("em {} h", minutes / 60),
        1440..=2879 => "em 1 dia".to_owned(),
        _ => format!("em {} dias", minutes / 1440),
    }
}

pub fn date(at: OffsetDateTime) -> String {
    format!("{:02}/{:02}/{}", at.day(), u8::from(at.month()), at.year())
}

/// A date and time a person reads in their own time zone. The server sends
/// the moment in RFC 3339 and `app.js` shows it with the clock of the device;
/// without a script the date and hour of the server stand.
pub fn local_time(at: Option<OffsetDateTime>) -> Html {
    let Some(at) = at else {
        return html! { "—" };
    };
    let stamp = at
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();
    html! {
        time datetime=(stamp) { (date(at)) " " (format!("{:02}:{:02}", at.hour(), at.minute())) }
    }
}

/// A moment in RFC 3339, for an attribute or a machine.
pub fn stamp(at: Option<OffsetDateTime>) -> String {
    at.map_or_else(
        || "—".to_owned(),
        |at| {
            at.format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default()
        },
    )
}

pub fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

// ---------------------------------------------------------------------------
// The offer card
// ---------------------------------------------------------------------------

pub fn photo(card: &ListingCard, eager: bool) -> Html {
    html! {
        div.plate {
            @if let Some(image) = &card.image_url {
                img src=(crate::devices::photo_src(image)) alt="" width="400" height="400" decoding="async"
                    loading=(if eager { "eager" } else { "lazy" }) referrerpolicy="no-referrer";
            }
            // Seen when there is no photo, or when it does not load.
            span.no-photo { (icon("photo")) "Sem foto" }
        }
    }
}

pub fn heart(shell: &Shell, id: &ListingId, title: &str, back: &str) -> Html {
    let on = shell.favorites.contains(id);
    html! {
        form.heart method="post" action="/ui/favorites" {
            input type="hidden" name="_csrf" value=(shell.csrf);
            input type="hidden" name="listing_id" value=(id);
            input type="hidden" name="back" value=(back);
            input type="hidden" name="action" value=(if on { "remove" } else { "add" });
            button type="submit" aria-pressed=(if on { "true" } else { "false" }) aria-label=(format!("Favoritar {title}")) { (icon("heart")) }
        }
    }
}

/// Price first, then what makes it comparable: instalments, delivery, store
/// and condition. What the store did not say is one quiet line.
pub fn offer(card: &ListingCard, shell: &Shell, back: &str, eager: bool) -> Html {
    let mut silent = Vec::new();
    if card.condition == shopper_domain::Condition::Unknown {
        silent.push("condição");
    }
    if card.shipping.is_none() {
        silent.push("frete");
    }
    html! {
        article.offer {
            (photo(card, eager))
            (heart(shell, &card.listing_id, &card.title, back))
            div.offer-body {
                (price_lines(card))
                h3 { a href=(format!("/listings/{}", card.listing_id)) { (card.title) } }
                @if let Some(shipping) = &card.shipping {
                    p.ship.free[shipping.free] { (shipping.label) }
                }
                @if let Some(told) = told(card) { p.facts { (told) } }
                p.facts {
                    b { (shell.store(&card.source_id)) }
                    @if card.condition != shopper_domain::Condition::Unknown {
                        " · " (condition_name(card.condition.as_str()))
                    }
                    @if let Some(place) = place_name(card) { " · " (place) }
                }
                @if card.stale { p.facts.warn { "Último dado conhecido, " (ago(shell.now, card.observed_at)) } }
                @if !silent.is_empty() {
                    p.facts.quiet { "Sem informação de " (silent.join(" e ")) }
                }
            }
        }
    }
}

/// Rating, sales and advertisement, when the store prints them.
fn told(card: &ListingCard) -> Option<String> {
    use shopper_domain::devices::{STATED_OFFICIAL, STATED_RATING, STATED_SOLD, STATED_SPONSORED};
    let stated = |key: &str| card.stated.get(key);
    let parts: Vec<String> = [
        stated(STATED_SPONSORED).map(|_| "Patrocinado".to_owned()),
        stated(STATED_RATING).map(|rating| format!("Nota {rating}")),
        stated(STATED_SOLD).map(|sold| format!("{sold} vendidos")),
        stated(STATED_OFFICIAL).map(|name| format!("Loja oficial {name}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The offer as an item of a list.
pub fn offer_card(card: &ListingCard, shell: &Shell, back: &str, eager: bool) -> Html {
    html! { li { (offer(card, shell, back, eager)) } }
}

pub fn price_lines(card: &ListingCard) -> Html {
    let discount = card.discount_percent();
    html! {
        div.prices {
            @if discount.is_some() {
                @if let Some(previous) = &card.previous_price {
                    p.was { span.sr { "Antes " } s { (money(previous)) } }
                }
            }
            div.now {
                (price_figure(card.price.as_ref()))
                @if let Some(percent) = discount { b.off { "−" (percent) "%" } }
            }
            @if card.price.is_some() {
                @if let Some(note) = card.stated.get(shopper_domain::devices::STATED_NOTE) { p.kind { (note) } }
                @else if let Some(note) = price_note(card) { p.kind { (note) } }
            }
            @if let Some(plan) = &card.installments {
                p.plan { (plan.count) "x de " (money(&plan.amount)) }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Icons, drawn for this app on a 24 grid
// ---------------------------------------------------------------------------

pub fn icon(name: &str) -> Html {
    let path = match name {
        "bag" => "M5 8h14l-1 12H6zM9 8V7a3 3 0 0 1 6 0v1",
        "search" => "M11 4a7 7 0 1 0 0 14a7 7 0 0 0 0-14M16.2 16.2 20.5 20.5",
        "grid" => "M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 14h6v6h-6z",
        "rows" => "M4 5h5v5H4zM4 14h5v5H4zM13 7h7M13 16h7",
        "heart" => "M12 20C5 15 3.5 11.500 3.500 9A4.500 4.500 0 0 1 12 7a4.500 4.500 0 0 1 8.500 2c0 2.500-1.500 6-8.500 11z",
        "bell" => "M6 17V11a6 6 0 0 1 12 0v6l1.500 1.500h-15zM10 21h4",
        "person" => "M12 4a4 4 0 1 0 0 8a4 4 0 0 0 0-8M4.500 20.500a7.500 7.500 0 0 1 15 0",
        "pulse" => "M3 12h4l2.500-6 5 12 2.500-6h4",
        "store" => "M4 10 5.500 4h13L20 10M5 10v10h14V10M4 10h16M10 20v-5h4v5",
        "key" => "M8 11a4 4 0 1 0 0 8a4 4 0 0 0 0-8M11 12.500 20 4M16 7.500l2.500 2.500",
        "sliders" => "M4 7h9M17 7h3M15 5v4M4 17h3M11 17h9M9 15v4",
        "phone" => "M7 3h10v18H7zM10.500 18h3",
        "back" => "M10 6 4 12l6 6M4 12h16",
        "exit" => "M13 5H5v14h8M10 12h10M16.500 8.500 20 12l-3.500 3.500",
        "clock" => "M12 4a8 8 0 1 0 0 16a8 8 0 0 0 0-16M12 8v4.500l3 2",
        "star" => "M12 4l2.400 5.200 5.600.700-4.100 3.900 1.100 5.600L12 16.600 7 19.400l1.100-5.600L4 9.900l5.600-.700z",
        "photo" => "M4 5h16v14H4zM4 16l5-5 4 4 2.500-2.500L20 17M15.500 8.500v.010",
        "close" => "M6 6l12 12M18 6 6 18",
        "sort" => "M7 5v14M4 16l3 3 3-3M17 19V5M14 8l3-3 3 3",
        "open" => "M10 5H5v14h14v-5M13 4h7v7M20 4l-9 9",
        "tag" => "M4 4h8l8 8-8 8-8-8zM8.500 8.500v.010",
        "copy" => "M9 9h11v11H9zM15 9V4H4v11h5",
        "check" => "M5 12.500l4.500 4.500L19 7.500",
        "again" => "M19 12a7 7 0 1 1-2.500-5.400M19 4v4h-4",
        _ => "M12 5v14M5 12h14",
    };
    html! {
        svg.i viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor"
            stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" { path d=(path) {} }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn a_wait_is_said_in_the_largest_whole_unit() {
        let now = datetime!(2026-12-27 15:00 UTC);
        for (at, text) in [
            (datetime!(2026-12-27 14:00 UTC), "em instantes"),
            (datetime!(2026-12-27 15:00:40 UTC), "em instantes"),
            (datetime!(2026-12-27 15:40 UTC), "em 40 min"),
            (datetime!(2026-12-27 16:00 UTC), "em 1 h"),
            (datetime!(2026-12-28 14:59 UTC), "em 23 h"),
            (datetime!(2026-12-28 15:00 UTC), "em 1 dia"),
            (datetime!(2026-12-30 16:00 UTC), "em 3 dias"),
        ] {
            assert_eq!(until(now, at), text);
        }
    }

    #[test]
    fn a_moment_is_sent_as_rfc3339_and_read_in_the_clock_of_the_reader() {
        let text = local_time(Some(datetime!(2026-12-27 15:00 UTC))).into_string();
        assert!(
            text.contains("<time datetime=\"2026-12-27T15:00:00Z\">"),
            "{text}"
        );
        assert!(text.contains("27/12/2026 15:00"), "{text}");
        assert!(!text.contains("UTC"), "{text}");
        assert!(APP_JS.contains("toLocaleString"));
        assert!(APP_CSS.contains("table.data td::before"));
    }

    #[test]
    fn a_theme_is_light_only_when_listed_so() {
        assert_eq!(color_scheme("gelo"), "light");
        assert_eq!(color_scheme("meianoite"), "dark");
        assert_eq!(color_scheme("unknown"), "dark");
        assert_eq!(known_theme("areia"), Some("areia"));
        assert_eq!(known_theme("Areia"), None);
    }
}
