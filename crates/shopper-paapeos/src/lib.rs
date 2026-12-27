//! paapeOS app adapter: serves the manifest, screens, personal actions,
//! personal alert events and local search over the same engine use cases.
//! The paapeOS core decides what a caller may see; this adapter only ever
//! answers for the person key the core names (`X-Paapeos-Person`), and shows
//! no personal data when it is absent.

use std::sync::Arc;

use axum::Router;
use paapeos_app_sdk::ui::{Block, Card, CardStyle, Cell, Column, Fact, Health, Status, Tone};
use paapeos_app_sdk::{
    button, ActionAnswer, ActionRequest, App, AppError, AppEvent, Caller, EventsAnswer, Manifest,
    ScreenAnswer, SearchAnswer, Secret,
};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::source::HealthState;
use shopper_domain::watch::{Watch, WatchRule, WatchState};
use shopper_domain::{ListingId, PersonId, WatchId};
use shopper_engine::sources::SourceView;
use shopper_engine::Engine;

pub const MANIFEST_TOML: &str = include_str!("../../../paapeos-app.toml");

pub struct PaapeosApp {
    engine: Arc<Engine>,
    manifest: Manifest,
    web_base_url: String,
}

impl PaapeosApp {
    /// Builds the adapter and validates the embedded manifest syntax.
    pub fn new(engine: Arc<Engine>, web_base_url: impl Into<String>) -> Result<Self, String> {
        let manifest = Manifest::from_toml(MANIFEST_TOML).map_err(|error| error.to_string())?;
        Ok(Self {
            engine,
            manifest,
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

    async fn explore(&self, principal: &Principal) -> ScreenAnswer {
        let sources = self.engine.list_sources().await.unwrap_or_default();
        let enabled = sources
            .iter()
            .filter(|source| source.enabled)
            .collect::<Vec<&SourceView>>();
        let fixtures = enabled.iter().filter(|source| source.fixture).count();
        let alerts = self
            .engine
            .list_alerts(principal, false, 4)
            .await
            .unwrap_or_default();
        let health = overall_health(&enabled);
        let mut blocks = vec![Block::Hero {
            eyebrow: "PaapeShopper".to_owned(),
            headline: format!(
                "{} fonte(s) habilitada(s) para busca{}.",
                enabled.len(),
                if fixtures > 0 {
                    format!(" ({fixtures} sintética(s) de teste)")
                } else {
                    String::new()
                }
            ),
            health,
            facts: vec![
                Fact {
                    value: enabled.len().to_string(),
                    label: "fontes habilitadas".to_owned(),
                },
                Fact {
                    value: alerts.len().to_string(),
                    label: "alertas recentes".to_owned(),
                },
            ],
        }];
        if alerts.is_empty() {
            blocks.push(Block::Notice {
                title: "Alertas".to_owned(),
                tone: Tone::Empty,
                text:
                    "Nenhum alerta recente. Crie monitores de preço na interface do PaapeShopper."
                        .to_owned(),
                detail: None,
                code: None,
            });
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
                            vec![format!("Evento: {}", alert.occurrence.event_kind)],
                            self.web_url(&format!("/listings/{}", card.listing_id)),
                        ),
                        None => (
                            "Anúncio indisponível".to_owned(),
                            None,
                            vec![format!("Evento: {}", alert.occurrence.event_kind)],
                            None,
                        ),
                    };
                    Card {
                        title,
                        subtitle,
                        lines,
                        footer: Some(
                            "Dados da origem; abra o PaapeShopper para detalhes.".to_owned(),
                        ),
                        url,
                        ..Card::default()
                    }
                })
                .collect();
            blocks.push(Block::Cards {
                title: "Alertas recentes".to_owned(),
                style: CardStyle::Row,
                cards,
            });
        }
        blocks.push(Block::Cards {
            title: "Interface completa".to_owned(),
            style: CardStyle::Panel,
            cards: vec![Card {
                title: "Abrir o PaapeShopper".to_owned(),
                subtitle: Some("Explorar, filtros, detalhes, favoritos e monitores".to_owned()),
                lines: vec![
                    "A pesquisa federada, os detalhes e o histórico ficam na interface dedicada."
                        .to_owned(),
                ],
                url: self.web_url("/"),
                ..Card::default()
            }],
        });
        ScreenAnswer::new(blocks)
    }

    async fn favorites(&self, principal: &Principal) -> ScreenAnswer {
        let favorites = self
            .engine
            .list_favorites(principal)
            .await
            .unwrap_or_default();
        let available = favorites.iter().filter(|view| view.card.is_some()).count();
        let mut blocks = vec![Block::Hero {
            eyebrow: "PaapeShopper".to_owned(),
            headline: format!("{available} anúncio(s) favorito(s)."),
            health: Health::Up,
            facts: vec![Fact {
                value: available.to_string(),
                label: "favoritos disponíveis".to_owned(),
            }],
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
                        url: self.web_url(&format!("/listings/{}", card.listing_id)),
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
        let mut blocks = vec![Block::Hero {
            eyebrow: "PaapeShopper".to_owned(),
            headline: format!("{} monitor(es), {} ativo(s).", watches.len(), active),
            health: Health::Up,
            facts: vec![
                Fact {
                    value: watches.len().to_string(),
                    label: "monitores".to_owned(),
                },
                Fact {
                    value: active.to_string(),
                    label: "ativos".to_owned(),
                },
            ],
        }];
        if watches.is_empty() {
            blocks.push(Block::Notice {
                title: "Monitores".to_owned(),
                tone: Tone::Empty,
                text: "Nenhum monitor criado.".to_owned(),
                detail: Some("Crie um monitor de preço na interface do PaapeShopper.".to_owned()),
                code: None,
            });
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

    async fn sources(&self) -> ScreenAnswer {
        let sources = self.engine.list_sources().await.unwrap_or_default();
        let enabled = sources
            .iter()
            .filter(|s| s.enabled)
            .collect::<Vec<&SourceView>>();
        let health = overall_health(&enabled);
        let mut facts = vec![
            Fact {
                value: sources.len().to_string(),
                label: "fontes carregadas".to_owned(),
            },
            Fact {
                value: enabled.len().to_string(),
                label: "habilitadas".to_owned(),
            },
            Fact {
                value: enabled.iter().filter(|s| s.fixture).count().to_string(),
                label: "sintéticas (fixture)".to_owned(),
            },
        ];
        facts.truncate(3);
        let rows = sources
            .iter()
            .map(|view| {
                let state = if !view.authorized {
                    (Health::Down, "bloqueada pela política".to_owned())
                } else if view.enabled {
                    (Health::Up, "habilitada".to_owned())
                } else {
                    (Health::Unknown, "desabilitada".to_owned())
                };
                let operations = view
                    .descriptor
                    .operations
                    .iter()
                    .map(|op| op.operation.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                vec![
                    Cell::Text {
                        text: if view.fixture {
                            format!("{} (fixture)", view.descriptor.name)
                        } else {
                            view.descriptor.name.clone()
                        },
                    },
                    Cell::Status {
                        health: state.0,
                        label: state.1,
                    },
                    Cell::Text { text: operations },
                ]
            })
            .collect();
        ScreenAnswer::new(vec![
            Block::Hero {
                eyebrow: "PaapeShopper".to_owned(),
                headline: format!(
                    "{} fonte(s) carregada(s); {} habilitada(s). Origens reais começam como candidatas não certificadas.",
                    sources.len(),
                    enabled.len()
                ),
                health,
                facts,
            },
            Block::Table {
                title: "Fontes".to_owned(),
                note: Some("Origens sintéticas (example.invalid) servem só a testes e não contam como cobertura.".to_owned()),
                columns: vec![
                    Column { label: "Fonte".to_owned(), numeric: false },
                    Column { label: "Estado".to_owned(), numeric: false },
                    Column { label: "Operações".to_owned(), numeric: false },
                ],
                rows,
            },
        ])
    }
}

impl App for PaapeosApp {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    async fn screen(&self, caller: &Caller, screen: &str) -> Result<ScreenAnswer, AppError> {
        match screen {
            "explore" => match Self::principal(caller) {
                Some(principal) => Ok(self.explore(&principal).await),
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
            "sources" => Ok(self.sources().await),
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
        let mut rows: Vec<_> = alerts
            .into_iter()
            .filter(|alert| after.is_empty() || alert.occurrence.id.as_str() > after)
            .collect();
        rows.sort_by(|a, b| a.occurrence.id.as_str().cmp(b.occurrence.id.as_str()));
        rows.truncate(100);
        let mut events = Vec::new();
        let mut next = after.to_owned();
        for alert in rows {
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
            event.url = self.web_url(&format!("/listings/{}", occurrence.listing_id));
            next = occurrence.id.as_str().to_owned();
            events.push(event);
        }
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
            result.url = self.web_url(&format!("/listings/{}", card.listing_id));
            results.push(result);
            if results.len() >= max {
                break;
            }
        }
        Ok(SearchAnswer { results })
    }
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
    let mut degraded = false;
    let mut down = false;
    for source in enabled {
        for health in &source.health {
            match health.state {
                HealthState::Degraded => degraded = true,
                HealthState::Blocked => down = true,
                _ => {}
            }
        }
    }
    if down {
        Health::Down
    } else if degraded {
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

fn rule_text(watch: &Watch) -> String {
    match &watch.rule {
        WatchRule::PriceBelow { target, .. } => {
            format!("preço abaixo de {}", target.format_localized("pt-BR"))
        }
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
