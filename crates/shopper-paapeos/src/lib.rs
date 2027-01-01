//! paapeOS app adapter: serves the manifest, screens, personal actions,
//! personal alert events and local search over the same engine use cases.
//! The paapeOS core decides what a caller may see; this adapter only ever
//! answers for the person key the core names (`X-Paapeos-Person`), and shows
//! no personal data when it is absent.

use shopper_domain::search::{SearchRequest, SearchState, SourceRunState, MAX_LIMIT};
use shopper_domain::SearchId;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

use axum::Router;
use paapeos_app_sdk::ui::{Block, Card, CardStyle, Cell, Column, Fact, Health, Status, Tone};
use paapeos_app_sdk::{
    button, ActionAnswer, ActionRequest, App, AppError, AppEvent, Caller, EventsAnswer, Manifest,
    ScreenAnswer, SearchAnswer, Secret,
};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::ports::ActivityQuery;
use shopper_domain::watch::{Watch, WatchRule, WatchState};
use shopper_domain::{ListingId, PersonId, WatchId};
use shopper_engine::sources::{catalog_groups, SourceView};
use shopper_engine::Engine;

pub const MANIFEST_TOML: &str = include_str!("../../../paapeos-app.toml");

pub struct PaapeosApp {
    engine: Arc<Engine>,
    manifest: Manifest,
    web_base_url: String,
    // The engine owns results and checks ownership. Keep only the latest
    // run pointer per person for the interactive portal session.
    recent: Mutex<HashMap<PersonId, (Instant, SearchId, String)>>,
}

impl PaapeosApp {
    /// Builds the adapter and validates the embedded manifest syntax.
    pub fn new(engine: Arc<Engine>, web_base_url: impl Into<String>) -> Result<Self, String> {
        let manifest = Manifest::from_toml(MANIFEST_TOML).map_err(|error| error.to_string())?;
        Ok(Self {
            engine,
            manifest,
            recent: Mutex::new(HashMap::new()),
            web_base_url: web_base_url.into().trim_end_matches('/').to_owned(),
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn principal(caller: &Caller) -> Option<Principal> {
        let person = caller.person.as_deref()?;
        let person_id = PersonId::parse(person).ok()?;
        Some(Principal {
            person_id,
            scopes: Scope::ALL.to_vec(),
            token_id: None,
        })
    }

    fn web_url(&self, path: &str) -> Option<String> {
        let base = url::Url::parse(&self.web_base_url).ok()?;
        if !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return None;
        }
        match base.host()? {
            url::Host::Domain(host)
                if host.trim_end_matches('.') == "localhost" || host.ends_with(".localhost") =>
            {
                return None
            }
            url::Host::Ipv4(ip) if ip.is_loopback() || ip.is_unspecified() => return None,
            url::Host::Ipv6(ip) if ip.is_loopback() || ip.is_unspecified() => return None,
            _ => {}
        }
        let url = format!("{}{}", self.web_base_url, path);
        ((url.starts_with("http://") || url.starts_with("https://")) && url.len() <= 2048)
            .then_some(url)
    }

    fn no_person(screen_title: &str) -> ScreenAnswer {
        ScreenAnswer::new(vec![Block::Notice {
            title: screen_title.to_owned(),
            tone: Tone::NotConfigured,
            text:
                "Abra o PaapeShopper por uma pessoa autenticada do paapeOS para ver dados pessoais."
                    .to_owned(),
            detail: None,
            code: None,
        }])
    }

    /// paapeOS names a person two ways: to a reverse proxy by the name they
    /// sign in with, to an app by an opaque key. An authenticated call that
    /// carries both joins them, so the storefront behind the proxy opens the
    /// profile this app already keeps. The name of a program of theirs
    /// (`ana/phone`) is not a name anybody signs in with, and joins nothing.
    async fn meet(&self, caller: &Caller, principal: &Principal) {
        let Some(name) = caller.actor.as_deref() else {
            return;
        };
        let name = name.trim();
        if name.is_empty() || name.contains('/') {
            return;
        }
        if let Err(error) = self
            .engine
            .link_paapeos_person(name, &principal.person_id)
            .await
        {
            tracing::warn!(%error, "could not link the paapeOS name to its profile");
        }
    }

    /// The short way into the storefront: open it, go on with a search, or
    /// see what a monitor found.
    async fn doorway(&self, principal: &Principal, storefront: String) -> ScreenAnswer {
        let searchable = self
            .engine
            .sources_for(principal)
            .await
            .unwrap_or_default()
            .iter()
            .filter(|view| view.enabled)
            .count();
        let mut blocks = vec![Block::Cards {
            title: "PaapeShopper".to_owned(),
            style: CardStyle::Panel,
            cards: vec![Card {
                title: "Abrir a loja".to_owned(),
                subtitle: Some(match searchable {
                    0 => "Nenhuma loja ativa".to_owned(),
                    1 => "Buscar em 1 loja".to_owned(),
                    n => format!("Buscar em {n} lojas"),
                }),
                url: Some(storefront),
                ..Card::default()
            }],
        }];
        let waiting = self
            .engine
            .waiting_ids(&principal.person_id)
            .await
            .map_or(0, |ids| ids.len());
        if waiting > 0 {
            blocks.push(Block::Cards {
                title: "Pedidos".to_owned(),
                style: CardStyle::Panel,
                cards: vec![Card {
                    title: match waiting {
                        1 => "1 pedido espera você".to_owned(),
                        n => format!("{n} pedidos esperam você"),
                    },
                    subtitle: Some("Um agente pediu, e só você confirma".to_owned()),
                    url: self.web_url("/requests"),
                    ..Card::default()
                }],
            });
        }
        let past = self
            .engine
            .past_searches(principal, 6)
            .await
            .unwrap_or_default();
        if !past.is_empty() {
            blocks.push(Block::Cards {
                title: "Últimas buscas".to_owned(),
                style: CardStyle::Row,
                cards: past
                    .into_iter()
                    .map(|search| {
                        let query: String =
                            url::form_urlencoded::byte_serialize(search.query.as_bytes()).collect();
                        Card {
                            url: self.web_url(&format!("/search?q={query}")),
                            subtitle: Some(match search.found {
                                1 => "1 anúncio".to_owned(),
                                n => format!("{n} anúncios"),
                            }),
                            title: search.query,
                            ..Card::default()
                        }
                    })
                    .collect(),
            });
        }
        blocks.push(self.recent_alerts(principal).await);
        ScreenAnswer::new(blocks)
    }

    async fn recent_alerts(&self, principal: &Principal) -> Block {
        let alerts = self
            .engine
            .list_alerts(principal, false, 4)
            .await
            .unwrap_or_default();
        if alerts.is_empty() {
            Block::Notice {
                title: "Alertas".to_owned(),
                tone: Tone::Empty,
                text: "Nenhum alerta recente.".to_owned(),
                detail: None,
                code: None,
            }
        } else {
            let cards = alerts
                .iter()
                .map(|alert| {
                    let (title, subtitle, lines, url) = match &alert.card {
                        Some(card) => (
                            card.title.clone(),
                            Some(format!(
                                "{} · {}",
                                card.price
                                    .as_ref()
                                    .map(|m| m.format_localized("pt-BR"))
                                    .unwrap_or_else(|| "Preço não informado pela fonte".to_owned()),
                                condition_pt(card.condition)
                            )),
                            vec![event_pt(&alert.occurrence.event_kind).to_owned()],
                            self.web_url(&format!("/listings/{}", card.listing_id))
                                .or_else(|| Some(card.url.as_str().to_owned())),
                        ),
                        None => (
                            "Anúncio indisponível".to_owned(),
                            None,
                            vec![event_pt(&alert.occurrence.event_kind).to_owned()],
                            None,
                        ),
                    };
                    Card {
                        title,
                        subtitle,
                        lines,
                        url,
                        ..Card::default()
                    }
                })
                .collect();
            Block::Cards {
                title: "Alertas recentes".to_owned(),
                style: CardStyle::Row,
                cards,
            }
        }
    }

    async fn explore(&self, principal: &Principal) -> ScreenAnswer {
        // Without an address a browser can open, the search stays here.
        if let Some(storefront) = self.web_url("/") {
            return self.doorway(principal, storefront).await;
        }
        let mut blocks = Vec::new();
        if let Ok(form) = paapeos_app_sdk::form(
            &self.manifest,
            "search_products",
            "Buscar produtos",
            [("query", "")],
        ) {
            blocks.push(form);
        }
        let recent = self.recent.lock().await.get(&principal.person_id).cloned();
        if let Some((_, id, query)) =
            recent.filter(|(at, _, _)| at.elapsed() < Duration::from_secs(1800))
        {
            match self
                .engine
                .search_page(principal, &id, None, Some(MAX_LIMIT))
                .await
            {
                Ok(page) => {
                    let text = match page.status {
                        SearchState::Queued | SearchState::Running => {
                            "Buscando nas lojas. Reabra Explorar para atualizar."
                        }
                        SearchState::Failed => {
                            "As lojas não responderam. Confira Fontes e tente novamente."
                        }
                        SearchState::Cancelled => "Busca cancelada.",
                        SearchState::Partial => {
                            "Resultados parciais. Algumas lojas não responderam."
                        }
                        SearchState::Complete if page.items.is_empty() => {
                            "Nenhum produto encontrado. Tente outro termo."
                        }
                        SearchState::Complete => "Toque em um produto para abrir a loja.",
                    };
                    blocks.push(Block::Notice {
                        title: format!("{} · {} resultados", query, page.total),
                        tone: if page.status == SearchState::Failed {
                            Tone::Failed
                        } else if page.items.is_empty() {
                            Tone::Empty
                        } else {
                            Tone::Good
                        },
                        text: text.into(),
                        detail: None,
                        code: None,
                    });
                    let stores = page
                        .sources
                        .iter()
                        .map(|source| {
                            let status = match source.status {
                                SourceRunState::Pending => "aguardando".to_owned(),
                                SourceRunState::Running => "buscando".to_owned(),
                                SourceRunState::Ok => format!("{} ofertas", source.count),
                                SourceRunState::AuthRequired | SourceRunState::AuthExpired => {
                                    "login necessário".to_owned()
                                }
                                SourceRunState::ChallengeRequired => {
                                    "verificação necessária".to_owned()
                                }
                                SourceRunState::RateLimited => {
                                    "limite de consultas atingido".to_owned()
                                }
                                _ => "indisponível".to_owned(),
                            };
                            format!("{}: {}", source.source_id, status)
                        })
                        .collect::<Vec<_>>();
                    if !stores.is_empty() {
                        blocks.push(Block::Notice {
                            title: "Lojas".into(),
                            tone: Tone::Good,
                            text: stores.join(" · "),
                            detail: None,
                            code: None,
                        });
                    }
                    let rows: Vec<_> = page
                        .items
                        .into_iter()
                        .map(|card| {
                            let favorite = button(
                                &self.manifest,
                                "favorite_add",
                                [("listing_id", card.listing_id.to_string())],
                            )
                            .unwrap_or_else(|_| Cell::text("Indisponível"));
                            vec![
                                Cell::Link {
                                    text: card.title,
                                    url: card.url.as_str().to_owned(),
                                },
                                Cell::text(
                                    card.price
                                        .as_ref()
                                        .map(|m| m.format_localized("pt-BR"))
                                        .unwrap_or_else(|| "Preço não informado".into()),
                                ),
                                Cell::text(card.source_id.to_string()),
                                favorite,
                            ]
                        })
                        .collect();
                    if !rows.is_empty() {
                        blocks.push(Block::Table {
                            title: "Produtos".into(),
                            note: None,
                            columns: vec![
                                Column::text("Produto"),
                                Column::text("Preço"),
                                Column::text("Loja"),
                                Column::text("Favoritos"),
                            ],
                            rows,
                        });
                    }
                }
                Err(_) => blocks.push(Block::Notice {
                    title: "Busca indisponível".into(),
                    tone: Tone::NotConfigured,
                    text: "Faça uma nova busca.".into(),
                    detail: None,
                    code: None,
                }),
            }
        }
        blocks.push(self.recent_alerts(principal).await);
        ScreenAnswer::new(blocks)
    }

    async fn favorites(&self, principal: &Principal) -> ScreenAnswer {
        let favorites = self
            .engine
            .list_favorites(principal)
            .await
            .unwrap_or_default();
        let available = favorites.iter().filter(|view| view.card.is_some()).count();
        let headline = match available {
            1 => "1 anúncio favorito.".to_owned(),
            n => format!("{n} anúncios favoritos."),
        };
        let mut blocks = vec![Block::Hero {
            eyebrow: "PaapeShopper".to_owned(),
            headline,
            health: Health::Up,
            facts: Vec::new(),
        }];
        if favorites.is_empty() {
            blocks.push(Block::Notice {
                title: "Favoritos".to_owned(),
                tone: Tone::Empty,
                text: "Nenhum anúncio favoritado.".to_owned(),
                detail: Some("Favorite um anúncio na tela de detalhes do PaapeShopper.".to_owned()),
                code: None,
            });
        } else {
            let cards = favorites
                .iter()
                .map(|view| match &view.card {
                    Some(card) => Card {
                        title: card.title.clone(),
                        eyebrow: Some(if card.stale {
                            "dado desatualizado".to_owned()
                        } else {
                            "anúncio".to_owned()
                        }),
                        subtitle: Some(format!(
                            "{} · {}",
                            card.price
                                .as_ref()
                                .map(|m| m.format_localized("pt-BR"))
                                .unwrap_or_else(|| "Preço não informado pela fonte".to_owned()),
                            condition_pt(card.condition)
                        )),
                        lines: view
                            .favorite
                            .note
                            .clone()
                            .map(|note| vec![format!("Nota: {note}")])
                            .unwrap_or_default(),
                        url: self
                            .web_url(&format!("/listings/{}", card.listing_id))
                            .or_else(|| Some(card.url.as_str().to_owned())),
                        ..Card::default()
                    },
                    None => Card {
                        title: "Anúncio indisponível no momento".to_owned(),
                        subtitle: Some(view.favorite.listing_id.to_string()),
                        ..Card::default()
                    },
                })
                .collect();
            blocks.push(Block::Cards {
                title: "Favoritos".to_owned(),
                style: CardStyle::Row,
                cards,
            });
        }
        ScreenAnswer::new(blocks)
    }

    async fn monitors(&self, principal: &Principal) -> Result<ScreenAnswer, AppError> {
        let watches = self
            .engine
            .list_watches(principal)
            .await
            .unwrap_or_default();
        let active = watches
            .iter()
            .filter(|w| w.state == WatchState::Active)
            .count();
        let monitors = match watches.len() {
            1 => "1 monitor".to_owned(),
            n => format!("{n} monitores"),
        };
        let actives = match active {
            1 => "1 ativo".to_owned(),
            n => format!("{n} ativos"),
        };
        let headline = format!("{monitors}, {actives}.");
        let mut blocks = vec![Block::Hero {
            eyebrow: "PaapeShopper".to_owned(),
            headline,
            health: Health::Up,
            facts: Vec::new(),
        }];
        if watches.is_empty() {
            blocks.push(Block::Notice {
                title: "Monitores".to_owned(),
                tone: Tone::Empty,
                text: "Nenhum monitor criado.".to_owned(),
                detail: Some("Crie um monitor de preço na loja do PaapeShopper.".to_owned()),
                code: None,
            });
            if let Some(url) = self.web_url("/monitors#novo") {
                blocks.push(Block::Cards {
                    title: "Criar monitor".to_owned(),
                    style: CardStyle::Row,
                    cards: vec![Card {
                        title: "Criar um monitor de preço".to_owned(),
                        subtitle: Some("Abrir o formulário de monitores".to_owned()),
                        url: Some(url),
                        ..Card::default()
                    }],
                });
            }
        } else {
            let mut rows = Vec::with_capacity(watches.len());
            for watch in &watches {
                let action = if watch.state == WatchState::Active {
                    "watch_pause"
                } else {
                    "watch_resume"
                };
                let action_cell =
                    button(&self.manifest, action, [("watch_id", watch.id.to_string())])
                        .map_err(|error| AppError::Failed(error.to_string()))?;
                rows.push(vec![
                    Cell::Text {
                        text: rule_text(watch),
                    },
                    Cell::Text {
                        text: target_text(watch),
                    },
                    Cell::Status {
                        health: if watch.state == WatchState::Active {
                            Health::Up
                        } else {
                            Health::Unknown
                        },
                        label: if watch.state == WatchState::Active {
                            "ativo".to_owned()
                        } else {
                            "pausado".to_owned()
                        },
                    },
                    Cell::Text {
                        text: format!("próxima: {}", short_time(Some(watch.next_run_at))),
                    },
                    action_cell,
                ]);
            }
            blocks.push(Block::Table {
                title: "Monitores".to_owned(),
                note: Some("Alertas disparam só em transições reais; a mesma ocorrência nunca é entregue duas vezes.".to_owned()),
                columns: vec![
                    Column { label: "Regra".to_owned(), numeric: false },
                    Column { label: "Alvo".to_owned(), numeric: false },
                    Column { label: "Estado".to_owned(), numeric: false },
                    Column { label: "Próxima verificação".to_owned(), numeric: false },
                    Column { label: "Ações".to_owned(), numeric: false },
                ],
                rows,
            });
        }
        Ok(ScreenAnswer::new(blocks))
    }

    async fn sources(&self, principal: Option<&Principal>) -> ScreenAnswer {
        let sources = match principal {
            Some(person) => self.engine.sources_for(person).await,
            None => self.engine.list_sources().await,
        }
        .unwrap_or_default();
        let enabled = sources
            .iter()
            .filter(|s| s.enabled)
            .collect::<Vec<&SourceView>>();
        let failing = enabled.iter().filter(|view| view.failing()).count();
        // One line for each group: dozens of stores are not read one by one
        // on a phone. The switches of each are in the web interface.
        let rows = catalog_groups()
            .into_iter()
            .filter_map(|group| {
                let here: Vec<&SourceView> = sources
                    .iter()
                    .filter(|view| view.group() == group)
                    .collect();
                let on: Vec<&SourceView> =
                    here.iter().copied().filter(|view| view.enabled).collect();
                let silent: Vec<&str> = on
                    .iter()
                    .filter(|view| view.failing())
                    .map(|view| view.descriptor.name.as_str())
                    .collect();
                (!here.is_empty()).then(|| {
                    vec![
                        Cell::text(group),
                        Cell::Status {
                            health: overall_health(&on),
                            label: format!("{} de {} ligadas", on.len(), here.len()),
                        },
                        Cell::text(if silent.is_empty() {
                            "Nenhuma".to_owned()
                        } else {
                            silent.join(", ")
                        }),
                    ]
                })
            })
            .collect();
        let mut blocks = vec![
            Block::Hero {
                eyebrow: "PaapeShopper".to_owned(),
                headline: format!("{} de {} lojas ligadas", enabled.len(), sources.len()),
                health: overall_health(&enabled),
                facts: vec![
                    Fact {
                        value: enabled.len().to_string(),
                        label: "ligadas".to_owned(),
                    },
                    Fact {
                        value: failing.to_string(),
                        label: "não responderam".to_owned(),
                    },
                ],
            },
            Block::Table {
                title: "Lojas por grupo".to_owned(),
                note: None,
                columns: vec![
                    Column::text("Grupo"),
                    Column::text("Estado"),
                    Column::text("Não responderam na última busca"),
                ],
                rows,
            },
        ];
        let has_account_source = sources.iter().any(|view| {
            view.descriptor
                .operations
                .iter()
                .any(|op| op.auth != shopper_domain::source::AuthKind::None)
        });
        if let Some(principal) = principal {
            if let Ok(accounts) = self.engine.list_accounts(principal).await {
                let needing: Vec<_> = accounts
                    .iter()
                    .filter(|a| {
                        matches!(
                            a.state,
                            shopper_domain::accounts::AccountState::ActionRequired
                                | shopper_domain::accounts::AccountState::Expired
                        )
                    })
                    .map(|a| a.source_id.to_string())
                    .collect();
                if !needing.is_empty() {
                    blocks.push(Block::Notice {
                        title: "Conta precisa entrar novamente".to_owned(),
                        tone: Tone::NotConfigured,
                        text: format!("Entre de novo em: {}.", needing.join(", ")),
                        detail: Some(
                            "Use o portal de contas no celular para renovar a sessão.".to_owned(),
                        ),
                        code: None,
                    });
                }
            }
        }
        if let (Some(person), Some(id)) = (principal, self.engine.official_source()) {
            let connection = self
                .engine
                .official_connection(&person.person_id, &id)
                .await;
            let name = sources
                .iter()
                .find(|view| view.descriptor.id == id)
                .map_or_else(|| id.to_string(), |view| view.descriptor.name.clone());
            if let Some(missing) = connection.and_then(|connection| connection.missing()) {
                blocks.push(Block::Notice {
                    title: format!("{name} não entra nas buscas"),
                    tone: Tone::NotConfigured,
                    text: format!("O que falta: {missing}."),
                    detail: Some(format!(
                        "O passo a passo está em Conectar {name}, na loja do PaapeShopper."
                    )),
                    code: None,
                });
                if let Some(url) = self.web_url(&format!("/connect/{id}")) {
                    blocks.push(Block::Cards {
                        title: name.clone(),
                        style: CardStyle::Row,
                        cards: vec![Card {
                            title: format!("Conectar {name}"),
                            subtitle: Some("Passo a passo".to_owned()),
                            url: Some(url),
                            ..Card::default()
                        }],
                    });
                }
            }
        }
        if has_account_source {
            if let Some(principal) = principal {
                if let Ok(ticket) = self.engine.issue_portal_ticket(principal).await {
                    if let Some(url) = self.web_url(&format!("/accounts/connect?ticket={ticket}")) {
                        blocks.push(Block::Cards {
                            title: "Contas e conexões".to_owned(),
                            style: CardStyle::Row,
                            cards: vec![Card {
                                title: "Gerenciar contas no celular".to_owned(),
                                subtitle: Some(
                                    "Conectar, consultar e revogar contas".to_owned(),
                                ),
                                lines: vec![
                                    "O segredo vai direto ao PaapeShopper por HTTPS e fica cifrado; o paapeOS cuida da identidade."
                                        .to_owned(),
                                ],
                                url: Some(url),
                                ..Card::default()
                            }],
                        });
                    }
                }
            }
        }
        if let Some(url) = self.web_url("/sources") {
            blocks.push(Block::Cards {
                title: "Ligar e desligar".to_owned(),
                style: CardStyle::Row,
                cards: vec![Card {
                    title: "Abrir a lista de lojas".to_owned(),
                    subtitle: Some(
                        "Por loja ou por grupo, e o motivo das que não são buscadas".to_owned(),
                    ),
                    url: Some(url),
                    ..Card::default()
                }],
            });
        }
        ScreenAnswer::new(blocks)
    }
}

impl App for PaapeosApp {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    async fn screen(&self, caller: &Caller, screen: &str) -> Result<ScreenAnswer, AppError> {
        match screen {
            "explore" => match Self::principal(caller) {
                Some(principal) => {
                    self.meet(caller, &principal).await;
                    Ok(self.explore(&principal).await)
                }
                None => Ok(Self::no_person("Explorar")),
            },
            "favorites" => match Self::principal(caller) {
                Some(principal) => Ok(self.favorites(&principal).await),
                None => Ok(Self::no_person("Favoritos")),
            },
            "monitors" => match Self::principal(caller) {
                Some(principal) => self.monitors(&principal).await,
                None => Ok(Self::no_person("Monitores")),
            },
            "sources" => {
                let principal = Self::principal(caller);
                Ok(self.sources(principal.as_ref()).await)
            }
            _ => Err(AppError::NotFound),
        }
    }

    async fn action(
        &self,
        caller: &Caller,
        action: &str,
        request: ActionRequest,
    ) -> Result<ActionAnswer, AppError> {
        let Some(principal) = Self::principal(caller) else {
            return Ok(ActionAnswer::failed(
                "Nenhuma pessoa identificada pelo paapeOS; nada foi alterado.",
            ));
        };
        match action {
            "search_products" => {
                let Some(query) = request
                    .text("query")
                    .map(str::trim)
                    .filter(|q| !q.is_empty())
                else {
                    return Ok(ActionAnswer::failed_at("query", "Digite um produto."));
                };
                let search = SearchRequest {
                    query: query.to_owned(),
                    limit: Some(MAX_LIMIT),
                    ..Default::default()
                };
                let run = match self.engine.start_search(&principal, search).await {
                    Ok(run) => run,
                    Err(_) => return Ok(ActionAnswer::failed(
                        "Não foi possível iniciar a busca. Confira as fontes e tente novamente.",
                    )),
                };
                {
                    let mut recent = self.recent.lock().await;
                    recent.retain(|_, (at, _, _)| at.elapsed() < Duration::from_secs(1800));
                    recent.insert(
                        principal.person_id.clone(),
                        (Instant::now(), run.id.clone(), query.to_owned()),
                    );
                }
                let _ = self
                    .engine
                    .wait_for_search(&run.id, Duration::from_millis(1500))
                    .await;
                Ok(ActionAnswer::succeeded(
                    "Busca iniciada. Consulte os resultados em Explorar.",
                ))
            }
            "favorite_add" => {
                let Some(id) = request
                    .text("listing_id")
                    .and_then(|raw| ListingId::parse(raw).ok())
                else {
                    return Ok(ActionAnswer::failed(
                        "Identificador de anúncio ausente ou inválido.",
                    ));
                };
                match self.engine.add_favorite(&principal, &id, None).await {
                    Ok(_) => Ok(ActionAnswer::succeeded("Anúncio adicionado aos favoritos.")),
                    Err(error) => Ok(ActionAnswer::failed(format!(
                        "Não foi possível favoritar: {}",
                        error.message()
                    ))),
                }
            }
            "favorite_remove" => {
                let Some(id) = request
                    .text("listing_id")
                    .and_then(|raw| ListingId::parse(raw).ok())
                else {
                    return Ok(ActionAnswer::failed(
                        "Identificador de anúncio ausente ou inválido.",
                    ));
                };
                match self.engine.remove_favorite(&principal, &id).await {
                    Ok(true) => Ok(ActionAnswer::succeeded("Anúncio removido dos favoritos.")),
                    Ok(false) => Ok(ActionAnswer::succeeded(
                        "O anúncio não estava nos favoritos.",
                    )),
                    Err(error) => Ok(ActionAnswer::failed(format!(
                        "Não foi possível remover: {}",
                        error.message()
                    ))),
                }
            }
            "watch_pause" | "watch_resume" => {
                let Some(id) = request
                    .text("watch_id")
                    .and_then(|raw| WatchId::parse(raw).ok())
                else {
                    return Ok(ActionAnswer::failed(
                        "Identificador de monitor ausente ou inválido.",
                    ));
                };
                let state = if action == "watch_pause" {
                    WatchState::Paused
                } else {
                    WatchState::Active
                };
                let patch = shopper_domain::watch::WatchPatch {
                    state: Some(state),
                    ..Default::default()
                };
                match self.engine.update_watch(&principal, &id, patch).await {
                    Ok(_) if state == WatchState::Paused => {
                        Ok(ActionAnswer::succeeded("Monitor pausado."))
                    }
                    Ok(_) => Ok(ActionAnswer::succeeded("Monitor retomado.")),
                    Err(error) => Ok(ActionAnswer::failed(format!(
                        "Não foi possível alterar o monitor: {}",
                        error.message()
                    ))),
                }
            }
            _ => Err(AppError::NotFound),
        }
    }

    async fn events(&self, caller: &Caller, after: &str) -> Result<EventsAnswer, AppError> {
        let unchanged = EventsAnswer {
            events: Vec::new(),
            next: after.to_owned(),
        };
        let Some(principal) = Self::principal(caller) else {
            return Ok(unchanged);
        };
        // AC-23: a core older than 0.17.0 does not receive personal events;
        // the alert inbox inside PaapeShopper remains complete.
        let Some(version) = caller.core_version.as_deref() else {
            return Ok(unchanged);
        };
        if version_lt(version, (0, 17, 0)) {
            return Ok(unchanged);
        }
        let alerts = self
            .engine
            .list_alerts(&principal, false, 500)
            .await
            .unwrap_or_default();
        let mut found: Vec<(String, AppEvent)> = Vec::new();
        for alert in alerts {
            let occurrence = &alert.occurrence;
            let (title, price) = match &alert.card {
                Some(card) => (
                    card.title.clone(),
                    card.price
                        .as_ref()
                        .map(|m| m.format_localized("pt-BR"))
                        .unwrap_or_else(|| "preço não informado".to_owned()),
                ),
                None => (
                    "anúncio indisponível".to_owned(),
                    "preço não informado".to_owned(),
                ),
            };
            let text = truncate_chars(&format!("Alerta: {title} — {price}"), 480);
            let mut event = AppEvent::new("alert_created", occurrence.id.as_str(), text);
            event.url = self
                .web_url(&format!("/listings/{}", occurrence.listing_id))
                .or_else(|| alert.card.as_ref().map(|card| card.url.as_str().to_owned()));
            found.push((occurrence.id.to_string(), event));
        }
        // A notice shows on a locked screen: it says that something waits and
        // not what, for how much or who asked. It has no button to confirm.
        for (key, id) in self
            .engine
            .waiting_notices(&principal.person_id)
            .await
            .unwrap_or_default()
        {
            let mut event = AppEvent::new(
                "request_waiting",
                key.as_str(),
                "1 pedido espera você no PaapeShopper.".to_owned(),
            );
            event.url = self.web_url(&format!("/requests/{id}"));
            found.push((key.to_string(), event));
        }
        let limits = ActivityQuery {
            kind: Some("limits".to_owned()),
            limit: 100,
            ..ActivityQuery::default()
        };
        for fact in self
            .engine
            .list_activity(&principal, &limits)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|fact| fact.operation == "limits.widen")
        {
            let mut event = AppEvent::new(
                "limits_widened",
                fact.id.as_str(),
                "Seus limites no PaapeShopper foram ampliados e valem em 1 hora. Se não foi você, abra Limites."
                    .to_owned(),
            );
            event.url = self.web_url("/limits");
            found.push((fact.id.to_string(), event));
        }
        for store in self.engine.device_stores(&principal) {
            let Some(stop) = store
                .consent
                .as_ref()
                .and_then(|consent| consent.stop.as_ref())
            else {
                continue;
            };
            let key = format!("device_stop_{}_{}", store.app, stop.at.unix_timestamp());
            let text = truncate_chars(
                &format!("{}: {}", store.name, stop.need.words(&store.name)),
                480,
            );
            let mut event = AppEvent::new("store_stopped", key.as_str(), text);
            event.url = self.web_url(&format!("/devices/stores/{}", store.app));
            found.push((key, event));
        }
        found.retain(|(id, _)| after.is_empty() || moment_of(id) > moment_of(after));
        found.sort_by(|a, b| moment_of(&a.0).cmp(moment_of(&b.0)));
        found.truncate(100);
        let next = found
            .last()
            .map_or_else(|| after.to_owned(), |(id, _)| id.clone());
        let events = found.into_iter().map(|(_, event)| event).collect();
        Ok(EventsAnswer { events, next })
    }

    async fn search(
        &self,
        caller: &Caller,
        query: &str,
        limit: u32,
    ) -> Result<SearchAnswer, AppError> {
        let Some(principal) = Self::principal(caller) else {
            return Ok(SearchAnswer {
                results: Vec::new(),
            });
        };
        let needle = shopper_domain::normalize::matching_key(query);
        if needle.chars().count() < 2 {
            return Ok(SearchAnswer {
                results: Vec::new(),
            });
        }
        let max = limit.clamp(1, 10) as usize;
        let favorites = self
            .engine
            .list_favorites(&principal)
            .await
            .unwrap_or_default();
        let mut results = Vec::new();
        for view in favorites {
            let Some(card) = view.card else { continue };
            if !shopper_domain::normalize::matching_key(&card.title).contains(&needle) {
                continue;
            }
            let subtitle = format!(
                "{} · {}",
                card.price
                    .as_ref()
                    .map(|m| m.format_localized("pt-BR"))
                    .unwrap_or_else(|| "Preço não informado pela fonte".to_owned()),
                condition_pt(card.condition)
            );
            let mut result = shopper_search_result(&card.title, subtitle);
            result.url = self
                .web_url(&format!("/listings/{}", card.listing_id))
                .or_else(|| Some(card.url.as_str().to_owned()));
            results.push(result);
            if results.len() >= max {
                break;
            }
        }
        Ok(SearchAnswer { results })
    }
}

/// Every id ends in the moment it was made, whatever it is of, so alerts and
/// requests share one place in the reading of the events.
fn moment_of(id: &str) -> &str {
    id.rsplit_once('_').map_or(id, |(_, moment)| moment)
}

fn shopper_search_result(title: &str, subtitle: String) -> paapeos_app_sdk::SearchResult {
    paapeos_app_sdk::SearchResult {
        kind: "listing".to_owned(),
        title: title.to_owned(),
        subtitle: Some(subtitle),
        url: None,
        screen: None,
    }
}

pub fn router(app: Arc<PaapeosApp>, secret: Secret) -> Router {
    paapeos_app_sdk::router(app, secret)
}

fn overall_health(enabled: &[&SourceView]) -> Health {
    if enabled.is_empty() {
        return Health::Unknown;
    }
    // Among dozens of stores one is always silent; what matters is how many.
    let failing = enabled.iter().filter(|view| view.failing()).count();
    if failing * 2 > enabled.len() {
        Health::Down
    } else if failing * 10 > enabled.len() {
        Health::Degraded
    } else {
        Health::Up
    }
}

fn condition_pt(condition: shopper_domain::Condition) -> &'static str {
    use shopper_domain::Condition::*;
    match condition {
        New => "Novo",
        Used => "Usado",
        Refurbished => "Recondicionado",
        ForParts => "Para peças / defeito",
        Unknown => "Condição não informada",
    }
}

fn event_pt(kind: &str) -> &'static str {
    match kind {
        "price_below" => "Preço abaixo do alvo",
        "price_dropped" => "Preço caiu",
        "lowest_price" => "Menor preço já visto",
        "back_in_stock" => "Voltou ao estoque",
        "availability_changed" => "Mudou de disponibilidade",
        "new_result" => "Anúncio novo",
        _ => "Novidade",
    }
}

fn rule_text(watch: &Watch) -> String {
    match &watch.rule {
        WatchRule::PriceBelow { target, .. } => {
            format!("preço abaixo de {}", target.format_localized("pt-BR"))
        }
        WatchRule::PriceDropped { percent } => format!("preço cair {percent}% ou mais"),
        WatchRule::LowestPrice => "menor preço já visto".to_owned(),
        WatchRule::BackInStock => "voltar ao estoque".to_owned(),
        WatchRule::AvailabilityChanged => "mudança de disponibilidade".to_owned(),
        WatchRule::NewResults { .. } => "novos resultados".to_owned(),
    }
}

fn target_text(watch: &Watch) -> String {
    if let Some(query) = &watch.query {
        format!("“{}”", truncate_chars(&query.query, 80))
    } else if let Some(listing) = &watch.listing_id {
        listing.to_string()
    } else {
        "—".to_owned()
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

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        text.chars().take(max).collect()
    }
}

fn version_lt(version: &str, minimum: (u32, u32, u32)) -> bool {
    let core = version
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()
        .unwrap_or("");
    let mut parts = core.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let parsed = (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    );
    parsed < minimum
}

#[allow(dead_code)]
fn _anchors(_: &Status, _: &PersonId) {}
