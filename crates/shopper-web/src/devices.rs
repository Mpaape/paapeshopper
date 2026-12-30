//! "Aparelhos": the Android devices of the person, their pairing, the
//! pictures they cut and the link of an offer they read.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use maud::{html, Html};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::devices::{AppState, Need, PICTURE_PATH};
use shopper_domain::{DeviceId, ListingId, PictureId, SourceId, ValidatedUrl};
use shopper_engine::devices::{Asker, DeviceStore, DeviceView, LinkOutcome, PairingCode};
use shopper_engine::Engine;

use crate::caller::{session, Caller};
use crate::shell::{ago, count, date, icon, layout, until, Frame, Shell};
use crate::{
    forbidden_page, html_response, not_found_page, redirect, shell_for, to_login, verify_csrf,
    EngineState, FormData,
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
    let stores = engine.device_stores(principal);
    let code = engine.pairing_code(principal);
    let may = principal.has(Scope::AccountsManage);
    if !may && devices.is_empty() && stores.is_empty() {
        return html! {};
    }
    html! {
        section.panel.glass #aparelhos data-live[!devices.is_empty() || code.is_some()] {
            h2 { "Aparelhos" }
            p.muted {
                "Um Android seu procura nos aplicativos das lojas, com a conta que está nele, e só quando você busca. "
                "Os anúncios que ele lê aparecem só para você. Ele não compra, não escreve e não passa por verificações."
            }
            @if !devices.is_empty() {
                ul.watches { @for device in &devices { (row(shell, device, &stores, may)) } }
            }
            @if !stores.is_empty() {
                h3 { "Lojas lidas por aparelho" }
                ul.watches { @for store in &stores { (store_row(shell, store, may)) } }
            }
            @if let Some(code) = &code { (steps(shell, engine, code, devices.is_empty())) }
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

/// Where the program and the whole guide are.
const GUIDE: &str = "https://github.com/Mpaape/paapeshopper/blob/main/deploy/device-host/GUIA.md";

/// From a telephone in a drawer to its first search.
fn steps(shell: &Shell, engine: &Engine, code: &PairingCode, first: bool) -> Html {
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
            p.muted { "Vale uma vez e vence " (until(shell.now, code.expires_at)) ". Se vencer, gere outro: o resto do que você fez continua valendo." }
            details open[first] {
                summary { "Preparar o aparelho e o computador" }
                ol {
                    li { "No aparelho, instale o aplicativo da loja e entre na sua conta. A senha fica só nele. Hoje só o Mercado Livre é lido." }
                    li { "Ligue a depuração USB: em Configurações, Sobre o telefone, toque sete vezes em Número da versão (ou Número de compilação). Depois, em Opções do desenvolvedor, ligue Depuração USB e Permanecer ativo." }
                    li { "Tire a senha da tela de bloqueio, ou deixe a tela sempre desbloqueada. Bloqueado, o aparelho não busca." }
                    li { "Ligue o aparelho, pelo USB, a um computador que fique ligado. Na tela dele, toque em Permitir e marque Sempre permitir." }
                    li { "Nesse computador, instale o " code { "adb" } " e o programa " code { "paapeshopper-aparelho" } ". O " a href=(GUIDE) target="_blank" rel="noopener noreferrer" { "guia de instalação" } " diz onde pegar os dois, no Windows e no Linux." }
                }
            }
            p { "No computador, com o aparelho ligado a ele:" }
            pre { "paapeshopper-aparelho parear --loja " (shop) " --codigo " (shown) " --nome \"Sala\"\npaapeshopper-aparelho rodar" }
            p.muted { "O aparelho aparece aqui em alguns segundos. Depois, leia os termos da loja e decida se quer ligá-la." }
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

/// One store: off until the person says yes, on since when, or stopped.
fn store_row(shell: &Shell, store: &DeviceStore, may: bool) -> Html {
    let page = format!("/devices/stores/{}", store.app);
    let stop = store.consent.as_ref().and_then(|c| c.stop.as_ref());
    let (tone, state) = match (&store.consent, stop) {
        (_, Some(_)) => ("bad", "Parada, espera você"),
        (Some(_), None) => ("good", "Ligada"),
        (None, _) => ("off", "Desligada"),
    };
    html! {
        li.watch.glass {
            i.dot data-tone=(tone) {}
            div.watch-what {
                p { b { (store.name) } " · " (state) }
                @if let Some(stop) = stop {
                    p.problem {
                        (stop.need.words(&store.name))
                        @if let Some(device) = &store.stopped_on { " Veja em: " (device) "." }
                    }
                }
                @match (&store.consent, store.terms) {
                    (Some(consent), _) => p.muted { "Você ligou em " (date(consent.given_at)) ". " a href=(page) { "Termos e risco" } },
                    (None, _) if !store.proven => p.muted { "Em prova: o leitor desta loja ainda não foi conferido." },
                    (None, Some(_)) => p { a href=(page) { "Ler os termos da loja e decidir" } },
                    (None, None) => p.muted { "Os termos desta loja ainda não foram lidos. Por isso ela não pode ser ligada." },
                }
            }
            @if may && store.consent.is_some() {
                div.watch-acts {
                    @if stop.is_some() { (act_form(shell, "resume", &store.app, "Já resolvi no aparelho")) }
                    (act_form(shell, "withdraw", &store.app, "Desligar"))
                }
            }
        }
    }
}

fn act_form(shell: &Shell, action: &str, app: &SourceId, label: &str) -> Html {
    html! {
        form method="post" action="/ui/devices" {
            input type="hidden" name="_csrf" value=(shell.csrf);
            input type="hidden" name="action" value=(action);
            input type="hidden" name="app" value=(app);
            button.quiet-button type="submit" { (label) }
        }
    }
}

#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct StoreQuery {
    #[serde(default)]
    falta: Option<String>,
}

/// What the terms of a store say, the risk, and the place to say yes.
pub(crate) async fn store_page(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(app): Path<String>,
    Query(query): Query<StoreQuery>,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let found = engine
        .device_stores(&principal)
        .into_iter()
        .find(|store| store.app.as_str() == app);
    let Some((store, terms)) = found.and_then(|store| Some((store.clone(), store.terms?))) else {
        return not_found_page("Nenhum aparelho seu lê esta loja.");
    };
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    let may = principal.has(Scope::AccountsManage) && caller.asker() == Asker::Person;
    let read_on: Vec<&str> = terms.read_on.rsplit('-').collect();
    let title = format!("{} pelo aparelho", store.name);
    let frame = Frame {
        title: &title,
        active: "devices",
        ..Default::default()
    };
    let body = html! {
        section.panel.glass.narrow.terms {
            h1 { (title) }
            @match (&store.consent, query.falta.as_deref()) {
                (Some(consent), _) => p { "Ligada por você em " (date(consent.given_at)) "." },
                (None, Some("conta")) => p.problem role="alert" { "Marque que a conta é sua para ligar a loja." },
                (None, Some(_)) => p.problem role="alert" { "A loja não foi ligada. Leia os termos abaixo e tente de novo." },
                (None, None) => p { "Desligada. Nada é lido nesta loja até você decidir aqui." },
            }
            h2 { "O que os termos dizem" }
            ul { @for said in terms.says { li { (said) } } }
            @if let Some(missing) = terms.not_read { p { b { "Não foi lido: " } (missing) } }
            p.muted {
                "Lidos em " (read_on.join("/")) ". "
                a href=(terms.address) target="_blank" rel="noopener noreferrer" { "Abrir os termos na loja" }
            }
            h2 { "O que você arrisca" }
            p { (terms.risk) }
            h2 { "O que o aparelho faz" }
            ul {
                li { "Quando você busca na página, abre a busca no aplicativo, com a conta que está nele, e lê a lista." }
                li { "Depois abre os primeiros anúncios e a tela de compartilhar, só para ler o link. Nada é enviado a ninguém." }
                li { "Não procura sozinho, nem para um monitor, nem para um agente de IA." }
                li { "Se a loja pedir uma verificação ou que você entre na conta, para e espera você." }
                li { "Não compra, não põe no carrinho, não escreve, e não guarda seu nome nem seu endereço." }
            }
            @if store.consent.is_some() {
                @if may { (act_form(&shell, "withdraw", &store.app, "Desligar esta loja")) }
            } @else if may && store.proven {
                form.fields method="post" action="/ui/devices" {
                    input type="hidden" name="_csrf" value=(shell.csrf);
                    input type="hidden" name="action" value="allow";
                    input type="hidden" name="app" value=(store.app);
                    input type="hidden" name="terms" value=(terms.read_on);
                    label.check { input type="checkbox" name="owner" value="yes" required; span { "A conta aberta neste aplicativo é minha, li o que está acima e aceito o risco." } }
                    button.main-button type="submit" { "Ligar " (store.name) }
                }
            } @else if !store.proven {
                p.muted { "O leitor desta loja ainda está em prova, e por isso ela não pode ser ligada." }
            } @else {
                p.muted { "Só a pessoa dona da conta decide, pela página aberta no paapeOS." }
            }
            p { a href="/sources#aparelhos" { "Voltar aos aparelhos" } }
        }
    };
    html_response(StatusCode::OK, layout(&frame, &shell, body))
}

fn row(shell: &Shell, device: &DeviceView, stores: &[DeviceStore], may: bool) -> Html {
    let (tone, state) = state(shell, device);
    let is_on = |app: &SourceId| {
        let store = stores.iter().find(|store| store.app == *app);
        store.is_some_and(|s| s.consent.as_ref().is_some_and(|c| c.stop.is_none()))
    };
    let ready: Vec<&str> = device
        .apps
        .iter()
        .filter(|app| app.searchable() && is_on(&app.app))
        .map(|app| app.name.as_str())
        .collect();
    let missing: Vec<&str> = device
        .apps
        .iter()
        .filter(|app| app.proven && app.need == Some(Need::AppMissing))
        .map(|app| app.name.as_str())
        .collect();
    // With an application of one store the others are not missed.
    let has_none = !device.apps.iter().any(AppState::searchable);
    let undecided = device.apps.iter().any(|app| {
        app.searchable()
            && stores
                .iter()
                .any(|store| store.app == app.app && store.consent.is_none())
    });
    html! {
        li.watch.glass {
            i.dot data-tone=(tone) {}
            div.watch-what {
                p { b { (device.name) } " · " (state) }
                @if let Some(need) = device.need { p.problem { (need.words("")) } }
                p {
                    @if ready.is_empty() { "Não procura em nenhuma loja" }
                    @else { "Procura em " (ready.join(", ")) }
                    @if ready.is_empty() && undecided { ". Falta você decidir, em Lojas lidas por aparelho." }
                }
                @if device.online && has_none && !missing.is_empty() {
                    p.problem { "Instale neste aparelho: " (missing.join(", ")) ". Depois entre na sua conta nele." }
                }
                @for app in &device.apps {
                    @match app.need {
                        // Not having an application is no trouble of the device.
                        Some(Need::AppMissing) => {}
                        Some(need) => p.problem { (need.words(&app.name)) },
                        None => {}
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
    let app = form.get("app").and_then(|app| SourceId::parse(app).ok());
    match form.get("action") {
        Some("code") => {
            let _ = engine.new_pairing_code(&principal);
        }
        Some("remove") => {
            if let Some(id) = form.get("id").and_then(|id| DeviceId::parse(id).ok()) {
                let _ = engine.remove_device(&principal, &id).await;
            }
        }
        Some("withdraw") => {
            if let Some(app) = &app {
                let _ = engine.withdraw_store(&principal, app).await;
            }
        }
        Some("allow" | "resume") if caller.asker() == Asker::Program => {
            return forbidden_page(&engine, &caller, &principal, &token).await;
        }
        Some("resume") => {
            if let Some(app) = &app {
                let _ = engine.resume_store(&principal, app).await;
            }
        }
        Some("allow") => {
            if let Some(app) = &app {
                let page = format!("/devices/stores/{app}");
                if form.get("owner") != Some("yes") {
                    return redirect(&format!("{page}?falta=conta"));
                }
                let terms = form.get("terms").unwrap_or_default();
                if engine.allow_store(&principal, app, terms).await.is_err() {
                    return redirect(&format!("{page}?falta=termos"));
                }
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
    if !verify_csrf(&token, &FormData::parse(&body)) || caller.asker() == Asker::Program {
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
