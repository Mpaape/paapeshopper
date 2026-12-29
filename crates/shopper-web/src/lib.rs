//! Server-rendered web interface. Every page is drawn from engine use cases;
//! listing content is always escaped by Maud, writes are protected by a
//! session cookie (HttpOnly, SameSite=Strict) and a per-session CSRF token.

mod pages;

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use maud::Html as Page;
use serde::Deserialize;
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::search::{SearchFilters, SearchRequest, SearchState, SortOrder};
use shopper_domain::watch::{NewWatch, WatchKind, WatchPatch, WatchRule, WatchState};
use shopper_domain::{
    parse_localized, CollectionId, Condition, Currency, ListingId, OccurrenceId, SavedSearchId,
    SourceId, WatchId,
};
use shopper_engine::Engine;

pub type EngineState = Arc<Engine>;

const SESSION_COOKIE: &str = "shopper_session";
const PORTAL_COOKIE: &str = "shopper_portal";
const APP_JS: &str = include_str!("../static/app.js");
const APP_CSS: &str = include_str!("../static/style.css");

/// The web routes with their HTML 404 fallback (standalone use and tests).
pub fn router() -> Router<EngineState> {
    routes().fallback(not_found)
}

/// The web routes without a fallback, for merging into the daemon.
pub fn routes() -> Router<EngineState> {
    Router::new()
        .route("/", get(explore))
        .route("/login", get(login_page).post(login_submit))
        .route("/logout", post(logout))
        .route("/static/app.js", get(static_js))
        .route("/static/style.css", get(static_css))
        .route("/ui/search", post(ui_search))
        .route("/search/{id}", get(search_page))
        .route("/ui/search/{id}/fragment", get(search_fragment))
        .route("/listings/{id}", get(listing_page))
        .route("/ui/listings/{id}/refresh", post(ui_refresh_listing))
        .route("/favorites", get(favorites_page))
        .route("/ui/favorites", post(ui_favorites))
        .route("/ui/collections", post(ui_collections))
        .route("/monitors", get(monitors_page))
        .route("/ui/watches", post(ui_create_watch))
        .route("/ui/watches/{id}/action", post(ui_watch_action))
        .route("/alerts", get(alerts_page))
        .route("/ui/alerts/{id}/read", post(ui_alert_read))
        .route("/sources", get(sources_page))
        .route("/ui/sources/{id}/action", post(ui_source_action))
        .route("/accounts", get(accounts_page))
        .route("/accounts/connect", get(accounts_connect_ticket))
        .route("/accounts/login/{id}", get(account_login_page))
        .route("/accounts/login/{id}/screen.png", get(account_login_screen))
        .route("/accounts/login/{id}/action", post(account_login_action))
        .route("/ui/accounts/login/start", post(ui_account_login_start))
        .route("/ui/accounts/{id}/query", post(ui_account_query))
        .route("/ui/accounts/connect", post(ui_account_connect))
        .route("/ui/accounts/{id}/verify", post(ui_account_verify))
        .route("/ui/accounts/{id}/revoke", post(ui_account_revoke))
        .route("/admin", get(admin_page))
        .layer(axum::middleware::map_response(security_headers))
}

/// CSP and hardening headers on every page. Listing content is still escaped
/// by the templates; the policy is a second barrier.
async fn security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' https: http: data:; style-src 'self'; script-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
    );
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    response
}

// ---------------------------------------------------------------------------
// Cookies, session, CSRF and small parsing helpers
// ---------------------------------------------------------------------------

fn redirect(to: &str) -> Response {
    let mut response = StatusCode::SEE_OTHER.into_response();
    if let Ok(value) = HeaderValue::from_str(to) {
        response.headers_mut().insert(LOCATION, value);
    }
    response
}

fn html_response(status: StatusCode, markup: Page) -> Response {
    let mut response = (status, Html(markup.into_string())).into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn cookie_token(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some(value) = part.strip_prefix(&format!("{name}=")) {
            let value = value.trim();
            if !value.is_empty() && value.len() <= 256 {
                return Some(value.to_owned());
            }
        }
    }
    None
}

fn session_token(headers: &HeaderMap) -> Option<String> {
    cookie_token(headers, SESSION_COOKIE)
}

async fn session(engine: &Arc<Engine>, headers: &HeaderMap) -> Option<(Principal, String)> {
    let token = session_token(headers)?;
    match engine.authenticate(&token).await {
        Ok(Some(principal)) => Some((principal, token)),
        _ => None,
    }
}

/// Accounts also accept the short-lived portal session created by a
/// one-time paapeOS ticket, with only the account-management scope.
async fn accounts_session(
    engine: &Arc<Engine>,
    headers: &HeaderMap,
) -> Option<(Principal, String)> {
    if let Some(found) = session(engine, headers).await {
        return Some(found);
    }
    let token = cookie_token(headers, PORTAL_COOKIE)?;
    let principal = engine.portal_principal(&token).await?;
    Some((principal, token))
}

fn csrf_for(token: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("paapeshopper-csrf|{token}").as_bytes());
    let mut out = String::with_capacity(32);
    for byte in digest.iter().take(16) {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.as_bytes().iter().zip(b.as_bytes().iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Parsed urlencoded form supporting repeated keys (checkbox groups).
struct FormData {
    pairs: Vec<(String, String)>,
}

impl FormData {
    fn parse(body: &Bytes) -> Self {
        let pairs = url::form_urlencoded::parse(body)
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        Self { pairs }
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn all(&self, key: &str) -> Vec<String> {
        self.pairs
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .filter(|v| !v.trim().is_empty())
            .collect()
    }
}

fn verify_csrf(principal_headers: &HeaderMap, token: &str, form: &FormData) -> bool {
    let _ = principal_headers;
    let supplied = form.get("_csrf").unwrap_or("");
    constant_time_eq(supplied, &csrf_for(token))
}

fn parse_brl(text: &str) -> Result<Option<shopper_domain::Money>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let currency = Currency::parse("BRL").map_err(|e| e.to_string())?;
    parse_localized(text, "pt-BR", &currency)
        .map(Some)
        .map_err(|_| "valor inválido; use o formato 1.099,90".to_owned())
}

fn parse_interval(text: &str) -> u32 {
    text.trim().parse::<u32>().unwrap_or(3600)
}

#[derive(Debug, Deserialize, Default)]
struct CursorQuery {
    #[serde(default)]
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct AlertsQuery {
    #[serde(default)]
    unread: Option<String>,
}

fn principal_can(principal: &Principal, scope: Scope) -> bool {
    principal.has(scope)
}

// ---------------------------------------------------------------------------
// Static assets and login
// ---------------------------------------------------------------------------

async fn static_js() -> Response {
    (
        [
            (CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (CACHE_CONTROL, "no-cache"),
        ],
        APP_JS,
    )
        .into_response()
}

async fn static_css() -> Response {
    (
        [
            (CONTENT_TYPE, "text/css; charset=utf-8"),
            (CACHE_CONTROL, "no-cache"),
        ],
        APP_CSS,
    )
        .into_response()
}

async fn login_page(State(engine): State<EngineState>, headers: HeaderMap) -> Response {
    if session(&engine, &headers).await.is_some() {
        return redirect("/");
    }
    html_response(StatusCode::OK, pages::login(None))
}

async fn login_submit(State(engine): State<EngineState>, body: Bytes) -> Response {
    let form = FormData::parse(&body);
    let token = form.get("token").unwrap_or("").trim();
    match engine.authenticate(token).await {
        Ok(Some(_)) => {
            let mut response = redirect("/");
            let cookie = format!(
                "{SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000"
            );
            if let Ok(value) = HeaderValue::from_str(&cookie) {
                response.headers_mut().insert(SET_COOKIE, value);
            }
            response
        }
        _ => html_response(
            StatusCode::UNAUTHORIZED,
            pages::login(Some("Token inválido ou revogado.")),
        ),
    }
}

async fn logout() -> Response {
    let mut response = redirect("/login");
    let cookie = format!("{SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(SET_COOKIE, value);
    }
    response
}

// ---------------------------------------------------------------------------
// Explore and search
// ---------------------------------------------------------------------------

async fn explore(State(engine): State<EngineState>, headers: HeaderMap) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let sources = engine.sources_for(&principal).await.unwrap_or_default();
    let history = engine
        .list_history(&principal, 10)
        .await
        .unwrap_or_default();
    let csrf = csrf_for(&token);
    html_response(
        StatusCode::OK,
        pages::explore(&principal, &csrf, &sources, &history, None),
    )
}

async fn ui_search(State(engine): State<EngineState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    let render_error = |message: &str| {
        let sources = Vec::new();
        let history = Vec::new();
        html_response(
            StatusCode::BAD_REQUEST,
            pages::explore(
                &principal,
                &csrf_for(&token),
                &sources,
                &history,
                Some(message),
            ),
        )
    };
    if !verify_csrf(&headers, &token, &form) {
        return render_error("Sessão expirada ou formulário inválido; recarregue a página.");
    }
    let query = form.get("query").unwrap_or("").trim().to_owned();
    let max_price = match parse_brl(form.get("max_price").unwrap_or("")) {
        Ok(value) => value,
        Err(message) => return render_error(&message),
    };
    let conditions = match form.get("condition").unwrap_or("") {
        "new" => vec![Condition::New],
        "used" => vec![Condition::Used],
        "refurbished" => vec![Condition::Refurbished],
        "for_parts" => vec![Condition::ForParts],
        _ => Vec::new(),
    };
    let order = match form.get("order").unwrap_or("relevance") {
        "price_asc" => SortOrder::PriceAsc,
        "price_desc" => SortOrder::PriceDesc,
        "newest" => SortOrder::Newest,
        _ => SortOrder::Relevance,
    };
    let mut sources: Vec<SourceId> = form
        .all("source")
        .into_iter()
        .filter_map(|s| SourceId::parse(s).ok())
        .collect();
    let tags = form.all("tag");
    let tags: Vec<_> = tags.iter().map(String::as_str).collect();
    if !tags.is_empty() {
        sources =
            match engine.tagged_sources(&principal, &sources, &tags).await {
                Ok(matches) if !matches.is_empty() => matches,
                Ok(_) => return render_error(
                    "Nenhuma loja selecionada corresponde às tags. Escolha outras tags ou lojas.",
                ),
                Err(_) => return render_error("Não foi possível consultar as lojas."),
            };
    }
    let request = SearchRequest {
        query,
        sources,
        filters: SearchFilters {
            max_price,
            conditions,
            ..Default::default()
        },
        order,
        limit: Some(25),
    };
    match engine.start_search(&principal, request).await {
        Ok(run) => redirect(&format!("/search/{}", run.id)),
        Err(error) => render_error(&error.message()),
    }
}

async fn search_page(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<CursorQuery>,
) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let Ok(search_id) = shopper_domain::SearchId::parse(&id) else {
        return not_found_page("Busca não encontrada.");
    };
    let page = match engine
        .search_page(&principal, &search_id, query.cursor.as_deref(), Some(25))
        .await
    {
        Ok(page) => page,
        Err(error) if error.code() == shopper_domain::ErrorCode::InvalidCursor => {
            return html_response(
                StatusCode::BAD_REQUEST,
                pages::message_page(
                    &principal,
                    &csrf_for(&token),
                    "Cursor inválido ou expirado. Volte à exploração.",
                ),
            )
        }
        Err(_) => return not_found_page("Busca não encontrada."),
    };
    let names = source_names(&engine).await;
    let csrf = csrf_for(&token);
    html_response(
        StatusCode::OK,
        pages::search(
            &principal,
            &csrf,
            &page,
            &names,
            &search_id,
            query.cursor.as_deref(),
        ),
    )
}

async fn search_fragment(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<CursorQuery>,
) -> Response {
    let Some((principal, _token)) = session(&engine, &headers).await else {
        return (StatusCode::UNAUTHORIZED, "sessão expirada").into_response();
    };
    let Ok(search_id) = shopper_domain::SearchId::parse(&id) else {
        return (StatusCode::NOT_FOUND, "não encontrada").into_response();
    };
    match engine
        .search_page(&principal, &search_id, query.cursor.as_deref(), Some(25))
        .await
    {
        Ok(page) => {
            let names = source_names(&engine).await;
            Html(
                pages::search_fragment(&page, &names, &search_id, query.cursor.as_deref())
                    .into_string(),
            )
            .into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "não encontrada").into_response(),
    }
}

async fn source_names(engine: &Arc<Engine>) -> Vec<(SourceId, String)> {
    engine
        .list_sources()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|view| (view.descriptor.id.clone(), view.descriptor.name.clone()))
        .collect()
}

// ---------------------------------------------------------------------------
// Listing detail
// ---------------------------------------------------------------------------

async fn listing_page(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let Ok(listing_id) = ListingId::parse(&id) else {
        return not_found_page("Anúncio não encontrado.");
    };
    let detail = match engine.get_listing(&principal, &listing_id).await {
        Ok(detail) => detail,
        Err(_) => return not_found_page("Anúncio não encontrado."),
    };
    let prices = engine
        .listing_prices(&principal, &listing_id)
        .await
        .unwrap_or_default();
    let favorite = engine
        .list_favorites(&principal)
        .await
        .unwrap_or_default()
        .into_iter()
        .any(|view| view.favorite.listing_id == listing_id);
    let collections = engine
        .list_collections(&principal)
        .await
        .unwrap_or_default();
    let names = source_names(&engine).await;
    let csrf = csrf_for(&token);
    html_response(
        StatusCode::OK,
        pages::listing(
            &principal,
            &csrf,
            &detail,
            &prices,
            favorite,
            &collections,
            &names,
        ),
    )
}

async fn ui_refresh_listing(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    let Ok(listing_id) = ListingId::parse(&id) else {
        return not_found_page("Anúncio não encontrado.");
    };
    let _ = engine.refresh_listing(&principal, &listing_id).await;
    redirect(&format!("/listings/{listing_id}"))
}

// ---------------------------------------------------------------------------
// Favorites and collections
// ---------------------------------------------------------------------------

async fn favorites_page(State(engine): State<EngineState>, headers: HeaderMap) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let favorites = engine.list_favorites(&principal).await.unwrap_or_default();
    let collections = engine
        .list_collections(&principal)
        .await
        .unwrap_or_default();
    let csrf = csrf_for(&token);
    let names = source_names(&engine).await;
    html_response(
        StatusCode::OK,
        pages::favorites(&principal, &csrf, &favorites, &collections, &names),
    )
}

async fn ui_favorites(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    let action = form.get("action").unwrap_or("add");
    let Ok(listing_id) = ListingId::parse(form.get("listing_id").unwrap_or("")) else {
        return not_found_page("Anúncio não encontrado.");
    };
    let back = form.get("back").unwrap_or("/favorites").to_owned();
    let back = if back.starts_with('/') && !back.starts_with("//") {
        back
    } else {
        "/favorites".to_owned()
    };
    let _ = principal_can(&principal, Scope::FavoritesWrite);
    match action {
        "remove" => {
            let _ = engine.remove_favorite(&principal, &listing_id).await;
        }
        _ => {
            let note = form
                .get("note")
                .map(str::to_owned)
                .filter(|n| !n.trim().is_empty());
            let collection = form
                .get("collection_id")
                .and_then(|c| CollectionId::parse(c).ok());
            if engine
                .add_favorite(&principal, &listing_id, note)
                .await
                .is_ok()
            {
                if let Some(collection_id) = collection {
                    let _ = engine
                        .add_collection_item(&principal, &collection_id, &listing_id)
                        .await;
                }
            }
        }
    }
    redirect(&back)
}

async fn ui_collections(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    match form.get("action").unwrap_or("create") {
        "delete" => {
            if let Ok(id) = CollectionId::parse(form.get("collection_id").unwrap_or("")) {
                let _ = engine.delete_collection(&principal, &id).await;
            }
        }
        "add_item" => {
            if let (Some(id), Some(listing)) = (
                CollectionId::parse(form.get("collection_id").unwrap_or("")).ok(),
                ListingId::parse(form.get("listing_id").unwrap_or("")).ok(),
            ) {
                let _ = engine.add_collection_item(&principal, &id, &listing).await;
            }
        }
        _ => {
            let title = form.get("title").unwrap_or("").trim();
            if !title.is_empty() {
                let _ = engine.create_collection(&principal, title).await;
            }
        }
    }
    redirect("/favorites")
}

// ---------------------------------------------------------------------------
// Monitors (watches) and alerts
// ---------------------------------------------------------------------------

async fn monitors_page(State(engine): State<EngineState>, headers: HeaderMap) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let watches = engine.list_watches(&principal).await.unwrap_or_default();
    let mut titles = std::collections::BTreeMap::new();
    for watch in &watches {
        if let Some(id) = &watch.listing_id {
            if !titles.contains_key(id) {
                if let Ok(detail) = engine.get_listing(&principal, id).await {
                    titles.insert(id.clone(), detail.card.title);
                }
            }
        }
    }
    let csrf = csrf_for(&token);
    html_response(
        StatusCode::OK,
        pages::monitors(&principal, &csrf, &watches, &titles),
    )
}

async fn ui_create_watch(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    let interval = parse_interval(form.get("interval_seconds").unwrap_or("3600"));
    let spec = if form.get("kind").unwrap_or("") == "query" {
        let sources: Vec<SourceId> = form
            .all("source")
            .into_iter()
            .filter_map(|s| SourceId::parse(s).ok())
            .collect();
        let max_price = parse_brl(form.get("max_price").unwrap_or(""))
            .ok()
            .flatten();
        let query = SearchRequest {
            query: form.get("query").unwrap_or("").trim().to_owned(),
            sources,
            filters: SearchFilters {
                max_price,
                conditions: Vec::new(),
                ..Default::default()
            },
            order: SortOrder::Relevance,
            limit: Some(50),
        };
        NewWatch {
            kind: WatchKind::Query,
            listing_id: None,
            query: Some(query),
            rule: WatchRule::NewResults {
                notify_existing: form.get("notify_existing").is_some(),
            },
            interval_seconds: Some(interval),
        }
    } else {
        let Ok(listing_id) = ListingId::parse(form.get("listing_id").unwrap_or("")) else {
            return not_found_page("Anúncio não encontrado.");
        };
        let target = match parse_brl(form.get("target").unwrap_or("")) {
            Ok(Some(target)) => target,
            _ => return redirect("/monitors"),
        };
        NewWatch {
            kind: WatchKind::Listing,
            listing_id: Some(listing_id),
            query: None,
            rule: WatchRule::PriceBelow {
                target,
                notify_first_below: true,
                rearm_hysteresis_bps: 0,
            },
            interval_seconds: Some(interval),
        }
    };
    let _ = engine.create_watch(&principal, spec).await;
    redirect("/monitors")
}

async fn ui_watch_action(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    let Ok(watch_id) = WatchId::parse(&id) else {
        return not_found_page("Monitor não encontrado.");
    };
    match form.get("action").unwrap_or("") {
        "pause" => {
            let _ = engine
                .update_watch(
                    &principal,
                    &watch_id,
                    WatchPatch {
                        state: Some(WatchState::Paused),
                        ..Default::default()
                    },
                )
                .await;
        }
        "resume" => {
            let _ = engine
                .update_watch(
                    &principal,
                    &watch_id,
                    WatchPatch {
                        state: Some(WatchState::Active),
                        ..Default::default()
                    },
                )
                .await;
        }
        "run" => {
            let _ = engine.run_watch_now(&principal, &watch_id).await;
        }
        "delete" => {
            let _ = engine.delete_watch(&principal, &watch_id).await;
        }
        _ => {}
    }
    redirect("/monitors")
}

async fn alerts_page(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Query(query): Query<AlertsQuery>,
) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let unread_only = query.unread.as_deref() == Some("1");
    let alerts = engine
        .list_alerts(&principal, unread_only, 100)
        .await
        .unwrap_or_default();
    let unread = engine.unread_alert_count(&principal).await.unwrap_or(0);
    let names = source_names(&engine).await;
    let csrf = csrf_for(&token);
    html_response(
        StatusCode::OK,
        pages::alerts(&principal, &csrf, &alerts, unread, unread_only, &names),
    )
}

async fn ui_alert_read(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    if let Ok(id) = OccurrenceId::parse(&id) {
        let _ = engine.mark_alert_read(&principal, &id).await;
    }
    redirect("/alerts")
}

// ---------------------------------------------------------------------------
// Sources, accounts and administration
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SourceQuery {
    tag: Option<String>,
}

async fn sources_page(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Query(filter): Query<SourceQuery>,
) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let sources = engine.list_sources().await.unwrap_or_default();
    let catalog: serde_json::Value =
        serde_json::from_str(include_str!("../../../catalog/candidates.json"))
            .unwrap_or(serde_json::Value::Null);
    let csrf = csrf_for(&token);
    html_response(
        StatusCode::OK,
        pages::sources(
            &principal,
            &csrf,
            &sources,
            &catalog,
            filter.tag.as_deref().filter(|tag| !tag.is_empty()),
        ),
    )
}

async fn ui_source_action(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    if let Ok(source_id) = SourceId::parse(&id) {
        match form.get("action").unwrap_or("") {
            "enable" => {
                let _ = engine
                    .set_source_enabled(&principal, &source_id, true)
                    .await;
            }
            "disable" => {
                let _ = engine
                    .set_source_enabled(&principal, &source_id, false)
                    .await;
            }
            "probe" => {
                let _ = engine.probe_source(&principal, &source_id).await;
            }
            _ => {}
        }
    }
    redirect("/sources")
}

#[derive(Debug, Deserialize, Default)]
struct TicketQuery {
    #[serde(default)]
    ticket: String,
    #[serde(default)]
    source: Option<String>,
}

async fn sources_with_auth(
    engine: &Arc<Engine>,
    want: shopper_domain::source::AuthKind,
) -> Vec<(String, String)> {
    engine
        .list_sources()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|view| view.descriptor.operations.iter().any(|op| op.auth == want))
        .map(|view| (view.descriptor.id.to_string(), view.descriptor.name))
        .collect()
}

async fn api_key_sources(engine: &Arc<Engine>) -> Vec<(String, String)> {
    sources_with_auth(engine, shopper_domain::source::AuthKind::ApiKey).await
}

async fn render_accounts(
    engine: &Arc<Engine>,
    principal: &Principal,
    token: &str,
    message: Option<&str>,
) -> Response {
    let accounts = if principal_can(principal, Scope::AccountsManage) {
        engine.list_accounts(principal).await.unwrap_or_default()
    } else {
        Vec::new()
    };
    let sources = api_key_sources(engine).await;
    let browser_sources =
        sources_with_auth(engine, shopper_domain::source::AuthKind::WebSession).await;
    let csrf = csrf_for(token);
    html_response(
        StatusCode::OK,
        pages::accounts(
            principal,
            &csrf,
            &accounts,
            &sources,
            &browser_sources,
            message,
        ),
    )
}

async fn accounts_page(State(engine): State<EngineState>, headers: HeaderMap) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &headers).await else {
        return redirect("/login");
    };
    render_accounts(&engine, &principal, &token, None).await
}

async fn accounts_connect_ticket(
    State(engine): State<EngineState>,
    Query(query): Query<TicketQuery>,
) -> Response {
    let Some((principal, session)) = engine.redeem_portal_ticket(&query.ticket).await else {
        return html_response(
            StatusCode::UNAUTHORIZED,
            pages::login(Some(
                "Link de conexão expirado ou já usado. Abra o PaapeShopper no paapeOS e gere um novo.",
            )),
        );
    };
    let mut location = "/accounts".to_owned();
    if let Some(source) = query
        .source
        .as_deref()
        .and_then(|id| SourceId::parse(id).ok())
    {
        if let Ok(login_id) = engine.start_browser_login(&principal, &source).await {
            location = format!("/accounts/login/{login_id}");
        }
    }
    let mut response = redirect(&location);
    let cookie =
        format!("{PORTAL_COOKIE}={session}; HttpOnly; SameSite=Strict; Path=/; Max-Age=1800");
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(SET_COOKIE, value);
    }
    response
}

async fn ui_account_connect(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    if !principal_can(&principal, Scope::AccountsManage) {
        return forbidden_page(&principal, &token);
    }
    let source_id = form.get("source_id").unwrap_or("").trim();
    let api_key = form.get("api_key").unwrap_or("");
    let label = form.get("label");
    let source_id = match SourceId::parse(source_id) {
        Ok(id) => id,
        Err(_) => {
            return render_accounts(
                &engine,
                &principal,
                &token,
                Some("Escolha uma origem válida."),
            )
            .await
        }
    };
    match engine
        .connect_account(
            &principal,
            shopper_engine::accounts::ConnectAccountInput {
                source_id,
                api_key: api_key.to_owned(),
                label: label.map(str::to_owned),
            },
        )
        .await
    {
        Ok(_) => redirect("/accounts"),
        Err(error) => {
            let message = match error.code() {
                shopper_domain::ErrorCode::UnsupportedOperation => {
                    "A conexão por API key não está disponível para esta origem ou falta configurar a chave mestra."
                }
                shopper_domain::ErrorCode::InvalidRequest => {
                    "Confira a origem e a API key: o valor precisa ter de 4 a 4096 caracteres sem espaços."
                }
                _ => "Não foi possível conectar a conta. Tente novamente.",
            };
            render_accounts(&engine, &principal, &token, Some(message)).await
        }
    }
}

async fn ui_account_verify(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    if !principal_can(&principal, Scope::AccountsManage) {
        return forbidden_page(&principal, &token);
    }
    let Ok(id) = shopper_domain::AccountId::parse(&id) else {
        return render_accounts(&engine, &principal, &token, Some("Conta inválida.")).await;
    };
    match engine.verify_account(&principal, &id).await {
        Ok(_) => redirect("/accounts"),
        Err(error) => {
            let message = match error.code() {
                shopper_domain::ErrorCode::PolicyBlocked => {
                    "O acesso foi revogado ou a conta precisa de atenção."
                }
                shopper_domain::ErrorCode::AuthRequired
                | shopper_domain::ErrorCode::AuthExpired => {
                    "A loja recusou a credencial desta conta."
                }
                shopper_domain::ErrorCode::NotFound => "Conta não encontrada.",
                _ => "Não foi possível testar a conta agora.",
            };
            render_accounts(&engine, &principal, &token, Some(message)).await
        }
    }
}

async fn ui_account_revoke(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    if let Ok(id) = shopper_domain::AccountId::parse(&id) {
        let _ = engine.revoke_account(&principal, &id).await;
    }
    redirect("/accounts")
}

async fn ui_account_login_start(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    if !principal_can(&principal, Scope::AccountsManage) {
        return forbidden_page(&principal, &token);
    }
    let source = match SourceId::parse(form.get("source_id").unwrap_or("")) {
        Ok(id) => id,
        Err(_) => {
            return render_accounts(&engine, &principal, &token, Some("Origem inválida.")).await
        }
    };
    match engine.start_browser_login(&principal, &source).await {
        Ok(login_id) => redirect(&format!("/accounts/login/{login_id}")),
        Err(error) => {
            let message = match error.code() {
                shopper_domain::ErrorCode::UnsupportedOperation => {
                    "O navegador supervisionado não está configurado neste servidor."
                }
                _ => "Não foi possível abrir o navegador agora.",
            };
            render_accounts(&engine, &principal, &token, Some(message)).await
        }
    }
}

async fn account_login_page(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &headers).await else {
        return redirect("/login");
    };
    if engine.browser_screenshot(&principal, &id).await.is_err() {
        return render_accounts(
            &engine,
            &principal,
            &token,
            Some("Sessão de login expirada ou inválida."),
        )
        .await;
    }
    let csrf = csrf_for(&token);
    html_response(StatusCode::OK, pages::account_login(&principal, &csrf, &id))
}

async fn account_login_screen(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Some((principal, _)) = accounts_session(&engine, &headers).await else {
        return redirect("/login");
    };
    match engine.browser_screenshot(&principal, &id).await {
        Ok(bytes) => {
            let mut response = (StatusCode::OK, bytes).into_response();
            response
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("image/png"));
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn account_login_action(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    if !principal_can(&principal, Scope::AccountsManage) {
        return forbidden_page(&principal, &token);
    }
    let action = form.get("action").unwrap_or("");
    let result = match action {
        "finish" => {
            match engine
                .finish_browser_login(&principal, &id, form.get("label"))
                .await
            {
                Ok(_) => return redirect("/accounts"),
                Err(error) => Err(error),
            }
        }
        "cancel" => return redirect("/accounts"),
        "click" => {
            let x = form
                .get("shot.x")
                .or_else(|| form.get("x"))
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0);
            let y = form
                .get("shot.y")
                .or_else(|| form.get("y"))
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0);
            engine
                .browser_action(
                    &principal,
                    &id,
                    "click",
                    serde_json::json!({"x": x, "y": y}),
                )
                .await
        }
        "type" => {
            engine
                .browser_action(
                    &principal,
                    &id,
                    "type",
                    serde_json::json!({"text": form.get("text").unwrap_or("")}),
                )
                .await
        }
        "key" => {
            engine
                .browser_action(
                    &principal,
                    &id,
                    "key",
                    serde_json::json!({"key": form.get("key").unwrap_or("Enter")}),
                )
                .await
        }
        "navigate" => {
            engine
                .browser_action(
                    &principal,
                    &id,
                    "navigate",
                    serde_json::json!({"url": form.get("url").unwrap_or("")}),
                )
                .await
        }
        _ => Err(shopper_engine::EngineError::coded(
            shopper_domain::ErrorCode::InvalidRequest,
            "ação inválida",
        )),
    };
    match result {
        Ok(_) => redirect(&format!("/accounts/login/{id}")),
        Err(_) => {
            render_accounts(
                &engine,
                &principal,
                &token,
                Some("A ação no navegador falhou; tente novamente."),
            )
            .await
        }
    }
}

async fn ui_account_query(
    State(engine): State<EngineState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &headers).await else {
        return redirect("/login");
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&headers, &token, &form) {
        return forbidden_page(&principal, &token);
    }
    if !principal_can(&principal, Scope::AccountsManage) {
        return forbidden_page(&principal, &token);
    }
    let Ok(id) = shopper_domain::AccountId::parse(&id) else {
        return render_accounts(&engine, &principal, &token, Some("Conta inválida.")).await;
    };
    match engine.read_account_data(&principal, &id).await {
        Ok(data) => {
            let csrf = csrf_for(&token);
            html_response(
                StatusCode::OK,
                pages::account_data(&principal, &csrf, &data),
            )
        }
        Err(error) => {
            let message = match error.code() {
                shopper_domain::ErrorCode::PolicyBlocked => {
                    "O acesso foi revogado ou a conta precisa entrar novamente."
                }
                shopper_domain::ErrorCode::NotFound => "Conta não encontrada.",
                shopper_domain::ErrorCode::UpstreamUnavailable => {
                    "O navegador supervisionado não respondeu."
                }
                _ => "Não foi possível consultar os dados agora.",
            };
            render_accounts(&engine, &principal, &token, Some(message)).await
        }
    }
}

async fn admin_page(State(engine): State<EngineState>, headers: HeaderMap) -> Response {
    let Some((principal, token)) = session(&engine, &headers).await else {
        return redirect("/login");
    };
    let audit = if principal_can(&principal, Scope::AdminSources) {
        engine.list_audit(&principal, 100).await.unwrap_or_default()
    } else {
        Vec::new()
    };
    let sources = engine.list_sources().await.unwrap_or_default();
    let csrf = csrf_for(&token);
    html_response(
        StatusCode::OK,
        pages::admin(&principal, &csrf, &audit, &sources),
    )
}

// ---------------------------------------------------------------------------
// Error pages
// ---------------------------------------------------------------------------

/// Rendered 404 page, also used by the daemon's global fallback.
pub async fn not_found() -> Response {
    not_found_page("Página não encontrada.")
}

fn not_found_page(message: &str) -> Response {
    html_response(
        StatusCode::NOT_FOUND,
        pages::simple_page("Não encontrado", message),
    )
}

fn forbidden_page(principal: &Principal, token: &str) -> Response {
    html_response(
        StatusCode::FORBIDDEN,
        pages::message_page(
            principal,
            &csrf_for(token),
            "Ação recusada: sessão expirada ou formulário inválido.",
        ),
    )
}

// Keep imports used in doc builds.
#[allow(dead_code)]
fn _anchors(_: SearchState, _: SavedSearchId) {}
