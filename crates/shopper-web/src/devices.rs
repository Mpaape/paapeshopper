//! "Aparelhos": the Android devices of the person, their pairing, the
//! pictures they cut and the link of an offer they read.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use maud::{html, Html};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::devices::{Need, PICTURE_PATH};
use shopper_domain::{DeviceId, ListingId, PictureId, ValidatedUrl};
use shopper_engine::devices::{DeviceView, LinkOutcome, PairingCode};
use shopper_engine::Engine;

use crate::caller::{session, Caller};
use crate::shell::{ago, count, icon, until, Shell};
use crate::{
    forbidden_page, not_found_page, redirect, to_login, verify_csrf, EngineState, FormData,
};

/// How long the page of an offer waits for its link. A device takes about
/// half a minute to find the offer again.
const LINK_WAIT: Duration = Duration::from_secs(50);

/// The address of a photo in a page. A picture cut by a device is asked of
/// this same server, whatever name it was reached by.
pub fn photo_src(url: &ValidatedUrl) -> &str {
    let path = url
        .as_str()
        .split_once("://")
        .and_then(|(_, rest)| rest.find('/').map(|at| &rest[at..]));
    match path {
        Some(path)
            if path
                .strip_prefix(PICTURE_PATH)
                .is_some_and(|id| PictureId::parse(id).is_ok()) =>
        {
            path
        }
        _ => url.as_str(),
    }
}

/// The part of the page of the stores about devices.
pub fn section(shell: &Shell, engine: &Arc<Engine>, principal: &Principal) -> Html {
    let devices = engine.devices_of(principal);
    let code = engine.pairing_code(principal);
    let may = principal.has(Scope::AccountsManage);
    if !may && devices.is_empty() {
        return html! {};
    }
    html! {
        section.panel.glass #aparelhos data-live[!devices.is_empty() || code.is_some()] {
            h2 { "Aparelhos" }
            p.muted {
                "Um Android seu procura nos aplicativos das lojas, com a conta que está nele. "
                "Os anúncios que ele lê aparecem só para você. Ele não compra, não escreve e não passa por verificações."
            }
            @if !devices.is_empty() {
                ul.watches { @for device in &devices { (row(shell, device, may)) } }
            }
            @if let Some(code) = &code { (steps(shell, engine, code)) }
            @if may {
                form method="post" action="/ui/devices" {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="code";
                    button.quiet-button type="submit" { @if code.is_some() { "Gerar outro código" } @else { "Adicionar aparelho" } }
                }
            }
        }
    }
}

fn steps(shell: &Shell, engine: &Engine, code: &PairingCode) -> Html {
    let shop = engine
        .config()
        .public_url
        .as_deref()
        .unwrap_or("https://shopper.example.org")
        .trim_end_matches('/');
    let shown = format!("{}-{}", &code.code[..4], &code.code[4..]);
    html! {
        div.pairing {
            p { "Código para o aparelho novo" }
            p.code { (shown) }
            p.muted { "Vale uma vez e vence " (until(shell.now, code.expires_at)) "." }
            p { "No computador em que o Android está ligado, com o nome que ele tem em " code { "adb devices" } ":" }
            pre { "paapeshopper-aparelho parear --loja " (shop) " --codigo " (shown) " --serial NOME --nome \"Sala\"\npaapeshopper-aparelho rodar" }
        }
    }
}

/// The tone of the dot and the state in a few words.
fn state(shell: &Shell, device: &DeviceView) -> (&'static str, String) {
    if !device.online {
        return match device.last_seen_at {
            Some(at) => ("off", format!("Desligado, visto {}", ago(shell.now, at))),
            None => ("off", "Desligado".to_owned()),
        };
    }
    if device.need.is_some() {
        return ("bad", "Precisa de você".to_owned());
    }
    match &device.busy {
        Some(words) => ("good", format!("Procurando “{words}”")),
        None => ("good", "Ligado e livre".to_owned()),
    }
}

fn row(shell: &Shell, device: &DeviceView, may: bool) -> Html {
    let (tone, state) = state(shell, device);
    let ready: Vec<&str> = device
        .apps
        .iter()
        .filter(|app| app.searchable())
        .map(|app| app.name.as_str())
        .collect();
    html! {
        li.watch.glass {
            i.dot data-tone=(tone) {}
            div.watch-what {
                p { b { (device.name) } " · " (state) }
                @if let Some(need) = device.need { p.problem { (need.words("")) } }
                p {
                    @if ready.is_empty() { "Ainda não procura em nenhum aplicativo" }
                    @else { "Procura em " (ready.join(", ")) }
                }
                @for app in &device.apps {
                    @match app.need {
                        // Not having an application is no trouble of the device.
                        Some(Need::AppMissing) => {}
                        Some(need) => p.problem { (need.words(&app.name)) },
                        None => @if !app.proven { p.muted { (app.name) ": em prova, ainda não procura nele" } },
                    }
                }
                p.muted {
                    @match &device.last_search {
                        Some(last) => {
                            "Última busca: “" (last.words) "”, " (count(last.found as usize, "anúncio", "anúncios")) ", " (ago(shell.now, last.at))
                        }
                        None => { "Ainda sem buscas" }
                    }
                }
            }
            @if may {
                div.watch-acts {
                    form method="post" action="/ui/devices" {
                        input type="hidden" name="_csrf" value=(shell.csrf);
                        input type="hidden" name="action" value="remove";
                        input type="hidden" name="id" value=(device.id);
                        button.quiet-button type="submit" { "Retirar" }
                    }
                }
            }
        }
    }
}

pub(crate) async fn act(
    State(engine): State<EngineState>,
    caller: Caller,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) || !principal.has(Scope::AccountsManage) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    match form.get("action") {
        Some("code") => {
            let _ = engine.new_pairing_code(&principal);
        }
        Some("remove") => {
            if let Some(id) = form.get("id").and_then(|id| DeviceId::parse(id).ok()) {
                let _ = engine.remove_device(&principal, &id).await;
            }
        }
        _ => {}
    }
    redirect("/sources#aparelhos")
}

pub(crate) async fn picture(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Response {
    let Some((principal, _)) = session(&engine, &caller).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok(id) = PictureId::parse(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match engine.device_picture(&principal, &id).await {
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

/// Reads the link of an offer on the device that showed it, and goes back to
/// the page of the offer.
pub(crate) async fn read_link(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    if !verify_csrf(&token, &FormData::parse(&body)) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let Ok(id) = ListingId::parse(&id) else {
        return not_found_page("Anúncio não encontrado.");
    };
    match engine.read_link(&principal, &id, LINK_WAIT).await {
        Ok(LinkOutcome::Known) => redirect(&format!("/listings/{id}")),
        Ok(LinkOutcome::Waiting) => redirect(&format!("/listings/{id}?link=lendo")),
        Ok(LinkOutcome::Unavailable) => redirect(&format!("/listings/{id}?link=sem")),
        Err(_) => not_found_page("Anúncio não encontrado."),
    }
}

/// What the page of an offer read by a device has in the place of what only
/// the store itself could answer.
pub fn link_form(shell: &Shell, id: &ListingId, searches: bool, outcome: Option<&str>) -> Html {
    html! {
        @match outcome {
            Some("lendo") => p.notice { "O aparelho ainda está lendo o link. Abra esta página de novo em um minuto." },
            Some("sem") => p.notice { "O aparelho não conseguiu ler o link agora. Veja em Lojas, Aparelhos, se ele está ligado e livre." },
            _ => {}
        }
        @if searches {
            p.muted { "O botão acima procura este título na loja. O link do próprio anúncio ainda não foi lido." }
            form method="post" action=(format!("/ui/listings/{id}/link")) {
                input type="hidden" name="_csrf" value=(shell.csrf);
                button.quiet-button.wide type="submit" { (icon("again")) "Ler o link no aparelho" }
            }
            p.muted { "Leva cerca de meio minuto." }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_picture_of_a_device_is_asked_of_this_server() {
        let src = |url: &str| photo_src(&ValidatedUrl::parse(url).unwrap()).to_owned();
        assert_eq!(
            src("https://shopper.example.org/pictures/pic_01abc"),
            "/pictures/pic_01abc"
        );
        for other in [
            "https://store.example.org/pictures/shoe.jpg",
            "https://store.example.org/pictures/pic_01abc?size=2",
            "https://store.example.org/a.jpg",
        ] {
            assert_eq!(src(other), other);
        }
    }
}
