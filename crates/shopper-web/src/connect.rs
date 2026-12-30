//! Connecting a store with an official API: what the store allows, the
//! application of this server and the account of each person, one step after
//! the other. It is written for who never made an application.

use maud::{html, Html};
use shopper_domain::auth::Scope;
use shopper_engine::official::{Connection, OfficialView};
use shopper_engine::storefront::{Absent, AbsentWhy};

use crate::shell::{bare, icon, layout, Frame, Shell};

const TERMS: &str = "https://developers.mercadolivre.com.br/pt_br/termos-e-condicoes";
const APPLICATIONS: &str = "https://developers.mercadolivre.com.br/devcenter";
const SUPPORT: &str = "https://developers.mercadolivre.com.br/pt_br/suporte-para-integradores";
const APP_NAME: &str = "PaapeShopper";
/// What the form of the store asks in up to 200 characters.
const APP_PURPOSE: &str = "Uso pessoal, só leitura: cada pessoa conecta a própria conta e vê produtos do catálogo, com preço e link, ao lado de ofertas de outras lojas. Não vende, não publica e não altera nada.";
const REQUEST: &str = "Assunto: autorização por escrito para uso da API em aplicativo pessoal (cláusulas 2.1, 5.2 e 5.4 dos Termos do Programa de Desenvolvedores)

Tenho um aplicativo de uso pessoal, sem fins comerciais, instalado em servidor próprio. Cada pessoa conecta a própria conta por OAuth 2.0 com PKCE, com permissão somente de leitura.

O aplicativo usa apenas:
- GET /products/search, para buscar produtos do catálogo;
- GET /products/{id}, para mostrar nome, foto, preço, condição e frete da oferta em destaque, com link para a página do produto;
- GET /users/bulk, para mostrar o apelido público do vendedor.

Os produtos aparecem com o nome da loja de origem, na mesma lista que ofertas de outras lojas. O preço visto fica guardado com a data, no histórico da própria pessoa. São no máximo 12 consultas por busca, feitas quando a pessoa busca ou pede um monitor.

Como os termos limitam a API à gestão de contas de vendedores e não permitem combinar o conteúdo com o de terceiros, peço autorização expressa e por escrito para este uso. Se não for possível, peço que indiquem o caminho oficial para compradores.";

pub fn href(source: &impl std::fmt::Display) -> String {
    format!("/connect/{source}")
}

pub fn button(source: &impl std::fmt::Display, name: &str) -> Html {
    html! { a.quiet-button href=(href(source)) { (icon("key")) "Conectar " (name) } }
}

/// The same words at the store itself, opened by the person in their own
/// browser. Nothing is read from there.
pub fn search_there(source: &str, query: &str) -> Option<String> {
    if source != "mercado-livre" {
        return None;
    }
    let words: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    let mut url = url::Url::parse("https://lista.mercadolivre.com.br/").ok()?;
    url.set_path(&words.join("-"));
    (!words.is_empty()).then(|| url.into())
}

/// Stores that only miss a connection, told on the first page.
pub fn missing(absent: &[Absent]) -> Html {
    html! {
        @for store in absent {
            @if let AbsentWhy::Connect(connection) = store.why {
                @if let Some(reason) = connection.missing() {
                    section.unconnected.glass aria-label=(store.name) {
                        p { b { (store.name) " não entra nas buscas" } ": " (reason) "." }
                        (button(&store.source_id, &store.name))
                    }
                }
            }
        }
    }
}

/// What a redirect back to the page says; anything else says nothing.
fn said(word: &str) -> Option<(&'static str, bool)> {
    Some(match word {
        "conectada" => ("Conta conectada. As próximas buscas já consultam a loja.", true),
        "autorizacao" => ("Autorização registrada.", true),
        "retirada" => ("Autorização retirada. A loja não será mais consultada.", true),
        "aplicativo" => ("Aplicativo guardado.", true),
        "recusada" => ("Você não autorizou o aplicativo na página da loja. Nada foi conectado.", false),
        "vencida" => ("A autorização demorou mais de dez minutos, já foi usada ou não começou aqui. Comece de novo.", false),
        "nao-aceita" => ("A loja não aceitou o aplicativo. Confira o número, a chave secreta e o endereço de retorno, e se ele já foi aprovado.", false),
        "fora" => ("A loja não respondeu. Tente de novo em alguns minutos.", false),
        "dados" => ("Nada foi guardado: confira os campos preenchidos.", false),
        _ => return None,
    })
}

fn copyable(id: &str, label: &str, value: &str) -> Html {
    html! {
        div.copyable {
            label for=(id) { (label) }
            @if value.contains('\n') {
                textarea id=(id) readonly rows="9" { (value) }
            } @else {
                input id=(id) type="text" readonly value=(value);
            }
            button.quiet-button type="button" data-copy=(id) { "Copiar" }
        }
    }
}

fn step(number: u8, title: &str, done: bool, body: Html) -> Html {
    html! {
        li.step data-done=(done) {
            h2 { span.number aria-hidden="true" { @if done { (icon("check")) } @else { (number) } } (title) @if done { span.sr { " (feito)" } } }
            div.step-body { (body) }
        }
    }
}

pub fn page(shell: &Shell, view: &OfficialView, word: Option<&str>) -> Html {
    let title = format!("Conectar {}", view.name);
    let admin = shell.principal.has(Scope::AdminSources);
    let post = |what: &str| format!("/ui/connect/{}/{what}", view.source_id);
    let has_app = view.client_id.is_some();
    let permitted = view.permission.is_some();
    let connected = view.connection == Connection::Connected;
    let secure = view
        .redirect_uri
        .as_deref()
        .is_some_and(|uri| uri.starts_with("https://"));
    layout(
        &Frame {
            title: &title,
            active: "sources",
            ..Default::default()
        },
        shell,
        html! {
            section.panel.glass.connect {
                h1 { (title) }
                @if let Some((text, good)) = word.and_then(said) {
                    p.notice data-good=(good) role="status" { (text) }
                }
                p {
                    @match view.connection.missing() {
                        Some(reason) => { "Situação: " b { (reason) } "." }
                        None => { "Situação: " b { "conectado" } ". As suas buscas consultam o catálogo do " (view.name) "." }
                    }
                }
                @if view.connection == Connection::NoVault {
                    p.notice { "Antes de tudo, o servidor precisa da chave que cifra as contas. Defina " code { "SHOPPER_MASTER_KEY" } " e inicie o PaapeShopper de novo." }
                }
                ol.steps {
                    (step(1, "Saiba o que a loja permite", permitted, html! {
                        p {
                            "Os termos do programa de desenvolvedores, lidos em 30/12/2026, permitem usar a API só para a gestão de contas de vendedores (cláusula 2.1) e não permitem mostrar o conteúdo combinado com o de outras lojas (cláusula 5.2). "
                            "Comparar preços fica fora disso. Por isso esta ligação só funciona depois que o Mercado Livre autorizar este uso por escrito."
                        }
                        p { a href=(TERMS) target="_blank" rel="noopener noreferrer" { "Ler os termos" } }
                    }))
                    (step(2, "Crie o aplicativo no Mercado Livre", has_app, html! {
                        p { "Um aplicativo serve ao servidor inteiro; quem administra faz isto uma vez. É preciso ter uma conta comum no Mercado Livre." }
                        ol.how {
                            li { "Abra " a href=(APPLICATIONS) target="_blank" rel="noopener noreferrer" { "Minhas aplicações" } ", entre com a sua conta e escolha " b { "Criar nova aplicação" } "." }
                            li { "Preencha o nome e a descrição com os textos abaixo. Em propósito, marque " b { "pessoal" } "." }
                            li { "No endereço de retorno (URI de redirect), cole o endereço abaixo exatamente como está." }
                            li { "Ligue a opção " b { "PKCE" } "." }
                            li { "Em permissões, deixe " b { "Usuários" } " e " b { "Publicação e sincronização" } " em " b { "somente leitura" } ". Deixe as demais desligadas." }
                            li { "Não marque tópicos de notificação. Aceite os termos só se concordar com eles e envie." }
                            li { "A loja analisa o pedido em até 3 dias úteis. Até a aprovação, o aplicativo não funciona." }
                        }
                        (copyable("app-name", "Nome", APP_NAME))
                        (copyable("app-purpose", "O que o aplicativo fará", APP_PURPOSE))
                        @match &view.redirect_uri {
                            Some(uri) => {
                                (copyable("app-return", "Endereço de retorno", uri))
                                @if !secure { p.problem { "Este endereço não começa com https. Defina " code { "SHOPPER_WEB_BASE_URL" } " com o endereço em que você abre o PaapeShopper antes de criar o aplicativo." } }
                            }
                            None => { p.problem { "Defina " code { "SHOPPER_WEB_BASE_URL" } " para saber o endereço de retorno." } }
                        }
                        (copyable("app-scopes", "Permissões pedidas na conexão", shopper_domain::official::READ_ONLY_SCOPES))
                    }))
                    (step(3, "Peça a autorização por escrito", permitted, html! {
                        p { "Envie o texto abaixo pelo " a href=(SUPPORT) target="_blank" rel="noopener noreferrer" { "suporte para integradores" } ". O formulário pede o número do aplicativo criado no passo 2. A aprovação do aplicativo não substitui esta resposta." }
                        (copyable("request", "Texto do pedido", REQUEST))
                        @if let Some(permission) = &view.permission {
                            p { "Registrada: " b { (permission.reference) } ", de " (day(permission.granted_on)) "." }
                        }
                        @if admin {
                            @if permitted {
                                form method="post" action=(post("permission")) {
                                    input type="hidden" name="_csrf" value=(shell.csrf);
                                    input type="hidden" name="action" value="withdraw";
                                    button.quiet-button type="submit" { "Retirar autorização" }
                                }
                            } @else {
                                form.fields method="post" action=(post("permission")) {
                                    input type="hidden" name="_csrf" value=(shell.csrf);
                                    label { span { "Onde está a resposta (número do chamado ou e-mail)" } input type="text" name="reference" required minlength="6" maxlength="200" autocomplete="off"; }
                                    label { span { "Data da resposta" } input type="date" name="granted_on" required; }
                                    label.check { input type="checkbox" name="confirm" value="yes" required; span { "Tenho a resposta do Mercado Livre que autoriza este uso" } }
                                    button.main-button type="submit" { "Registrar autorização" }
                                }
                            }
                        }
                    }))
                    (step(4, "Guarde o número e a chave do aplicativo", has_app, html! {
                        @if let Some(id) = &view.client_id { p { "Aplicativo guardado: " code { (id) } "." } }
                        @if admin {
                            p { "Os dois aparecem na página do aplicativo, em Minhas aplicações. A chave fica cifrada no servidor e não é mostrada de novo." }
                            form.fields method="post" action=(post("app")) {
                                input type="hidden" name="_csrf" value=(shell.csrf);
                                label { span { "Número do aplicativo (App ID)" } input type="text" name="client_id" inputmode="numeric" required maxlength="32" autocomplete="off"; }
                                label { span { "Chave secreta (Secret Key)" } input type="password" name="client_secret" required maxlength="256" autocomplete="off"; }
                                button.main-button type="submit" { (if has_app { "Trocar" } else { "Guardar" }) }
                            }
                        } @else { p.muted { "Quem administra o servidor faz esta parte." } }
                    }))
                    (step(5, "Conecte a sua conta", connected, html! {
                        p { "Cada pessoa conecta a própria conta. A senha é digitada só na página da loja; o PaapeShopper recebe uma permissão de leitura, que você pode retirar quando quiser." }
                        @match view.connection {
                            Connection::Connected | Connection::NotConnected | Connection::Expired => {
                                form method="post" action=(post("start")) {
                                    input type="hidden" name="_csrf" value=(shell.csrf);
                                    button.main-button type="submit" { (if connected { "Conectar de novo" } else { "Conectar minha conta" }) }
                                }
                                @if let Some(account) = &view.account {
                                    form method="post" action=(format!("/ui/accounts/{account}/revoke")) {
                                        input type="hidden" name="_csrf" value=(shell.csrf);
                                        button.quiet-button type="submit" { "Desconectar" }
                                    }
                                }
                            }
                            _ => { p.muted { "Disponível quando os passos anteriores estiverem prontos." } }
                        }
                    }))
                }
                h2 { "O que aparece nas buscas" }
                p { "Até 10 produtos do catálogo por busca, com foto, preço, condição, vendedor e frete da oferta em destaque, lidos na hora. Anúncios fora do catálogo, como a maior parte dos usados, não são oferecidos pela API; para eles, use o link “Ver no Mercado Livre” nos resultados." }
            }
        },
    )
}

fn day(date: time::Date) -> String {
    format!(
        "{:02}/{:02}/{}",
        date.day(),
        u8::from(date.month()),
        date.year()
    )
}

/// A form may not lead to another site, so the last step is a link.
pub fn leaving(shell: &Shell, view: &OfficialView, address: &str) -> Html {
    layout(
        &Frame {
            title: "Autorizar na loja",
            active: "sources",
            ..Default::default()
        },
        shell,
        html! {
            section.panel.glass.narrow {
                h1 { "Autorizar no " (view.name) }
                p { "A próxima página é do " (view.name) ", em auth.mercadolivre.com.br. Entre, confira o nome do aplicativo e autorize. Você volta para cá em seguida." }
                a.main-button href=(address) rel="noreferrer" { "Continuar no " (view.name) }
                p.muted { "O pedido vale por dez minutos." }
            }
        },
    )
}

/// The browser does not bring the session along when another site leads here;
/// it does when the person follows a link of this one.
pub fn returning(here: &str) -> Html {
    bare(
        "Concluir a conexão",
        html! {
            section.panel.glass.narrow {
                h1 { "Falta um toque" }
                p { "A loja respondeu. Toque para concluir a conexão com a sua conta." }
                a.main-button href=(here) { "Concluir" }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_texts_fit_the_forms_of_the_store() {
        assert!(APP_PURPOSE.chars().count() <= 200);
        assert!(REQUEST.chars().count() <= 5000);
        let name = APP_NAME.to_lowercase();
        for word in ["mercado", "livre", "pagamento", "envios"] {
            assert!(!name.contains(word));
        }
    }

    #[test]
    fn the_search_at_the_store_keeps_only_words() {
        assert_eq!(
            search_there("mercado-livre", "Memória DDR4 16GB / usada?").as_deref(),
            Some("https://lista.mercadolivre.com.br/mem%C3%B3ria-ddr4-16gb-usada")
        );
        assert_eq!(search_there("mercado-livre", "../?&"), None);
        assert_eq!(search_there("kabum", "ddr4"), None);
    }
}
