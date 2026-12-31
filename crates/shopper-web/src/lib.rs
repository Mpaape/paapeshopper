//! Server-rendered web interface. Every page is drawn from engine use cases;
//! listing content is always escaped by Maud, writes are protected by a
//! session cookie (HttpOnly, SameSite=Strict) and a per-session CSRF token.

mod ask;
pub mod caller;
mod connect;
mod devices;
mod home;
mod offer;
mod pages;
mod requests;
mod results;
mod sell;
mod shell;

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, RawQuery, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_TYPE, COOKIE, HOST, LOCATION, REFERER, SET_COOKIE, VARY,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use maud::Html as Page;
use serde::Deserialize;
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::facets::Facet;
use shopper_domain::search::{SearchFilters, SearchRequest, SortOrder};
use shopper_domain::source::OperationName;
use shopper_domain::watch::{NewWatch, WatchKind, WatchPatch, WatchRule, WatchState};
use shopper_domain::{
    parse_localized, CollectionId, Currency, ListingId, OccurrenceId, SourceId, WatchId,
};
use shopper_engine::devices::Asker;
use shopper_engine::sources::SourceView;
use shopper_engine::Engine;

use crate::ask::Ask;
use crate::caller::{session, vouch, Caller};
pub use crate::caller::{ProxyTrust, WebConfig};
use crate::shell::Shell;

pub type EngineState = Arc<Engine>;

const SESSION_COOKIE: &str = "shopper_session";
const PORTAL_COOKIE: &str = "shopper_portal";
const THEME_COOKIE: &str = "shopper_theme";
/// How long the first page of a search waits for the stores.
const FIRST_PAGE_WAIT: std::time::Duration = std::time::Duration::from_millis(350);

/// The web routes with their HTML 404 fallback (standalone use and tests).
pub fn router() -> Router<EngineState> {
    routes().fallback(not_found)
}

/// The web routes without a fallback, for merging into the daemon. No
/// identity header is read.
pub fn routes() -> Router<EngineState> {
    routes_with(WebConfig::default())
}

/// The web routes as this installation stands behind its proxy.
pub fn routes_with(web: WebConfig) -> Router<EngineState> {
    Router::new()
        .route("/", get(home_page))
        .route("/login", get(login_page).post(login_submit))
        .route("/logout", post(logout))
        .route("/static/app.js", get(static_js))
        .route("/static/theme.css", get(static_theme))
        .route("/static/style.css", get(static_css))
        .route("/static/archivo.woff2", get(static_font))
        .route("/static/archivo-OFL.txt", get(static_font_license))
        .route("/ui/theme", post(ui_theme))
        .route("/search", get(search_page))
        .route("/search/{id}", get(search_by_id))
        .route("/ui/search/renew", post(ui_renew_search))
        .route("/ui/saved", post(ui_saved))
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
        .route("/ui/sources", post(ui_source_group))
        .route("/ui/sources/{id}/action", post(ui_source_action))
        .route("/devices/stores/{app}", get(devices::store_page))
        .route("/ui/devices", post(devices::act))
        .route("/ui/listings/{id}/link", post(devices::read_link))
        .route("/pictures/{id}", get(devices::picture))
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
        .route("/connect/{source}", get(connect_page))
        .route("/connect/{source}/callback", get(connect_callback))
        .route(
            "/ui/connect/{source}/permission",
            post(ui_connect_permission),
        )
        .route("/ui/connect/{source}/app", post(ui_connect_app))
        .route("/ui/connect/{source}/start", post(ui_connect_start))
        .route("/requests", get(requests::list))
        .route("/requests/export", get(requests::export_mine))
        .route("/requests/{id}", get(requests::one))
        .route("/ui/requests", post(requests::act_on_all))
        .route("/ui/requests/{id}", post(requests::act_on_one))
        .route("/sell", get(sell::list))
        .route("/ui/sell", post(sell::begin))
        .route("/sell/{id}", get(sell::one))
        .route("/ui/sell/{id}", post(sell::change))
        .route(
            "/ui/sell/{id}/photos",
            post(sell::add_photos).layer(DefaultBodyLimit::max(sell::MAX_UPLOAD_BYTES)),
        )
        .route("/sell/{id}/photos/{photo}", get(sell::photo))
        .route("/limits", get(requests::limits))
        .route("/ui/limits", post(requests::change_limits))
        .route("/agents", get(requests::agents))
        .route("/ui/agents", post(requests::change_agents))
        .route("/history", get(requests::history))
        .route("/history/export", get(requests::export_history))
        .route("/ui/sellers/erase", post(requests::erase_seller))
        .route("/admin", get(admin_page))
        .layer(axum::middleware::from_fn_with_state(Arc::new(web), vouch))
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
    // No other site is told where a person comes from.
    headers.insert("referrer-policy", HeaderValue::from_static("same-origin"));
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

/// Accounts also accept the short-lived portal session created by a
/// one-time paapeOS ticket, with only the account-management scope.
async fn accounts_session(engine: &Arc<Engine>, caller: &Caller) -> Option<(Principal, String)> {
    if let Some(found) = session(engine, caller).await {
        return Some(found);
    }
    let token = caller.cookie(PORTAL_COOKIE)?;
    let principal = engine.portal_principal(&token).await?;
    Some((principal, token))
}

/// Whether whoever asks may sign in to a store. Where paapeOS says who a
/// person is, a session opened with a token may be of a program: it does not.
/// The one-time ticket of paapeOS is of a person.
async fn signs_in_to_stores(engine: &Arc<Engine>, caller: &Caller, principal: &Principal) -> bool {
    principal.has(Scope::AccountsManage)
        && (caller.asker() == Asker::Person || session(engine, caller).await.is_none())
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

fn verify_csrf(token: &str, form: &FormData) -> bool {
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

fn asset(kind: &'static str, body: impl IntoResponse) -> Response {
    // The page names each file with its version, so it never goes stale.
    (
        [
            (CONTENT_TYPE, kind),
            (CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        body,
    )
        .into_response()
}

async fn static_js() -> Response {
    asset("application/javascript; charset=utf-8", shell::APP_JS)
}

async fn static_theme() -> Response {
    asset("text/css; charset=utf-8", shell::THEME_CSS)
}

async fn static_css() -> Response {
    asset("text/css; charset=utf-8", shell::APP_CSS)
}

async fn static_font() -> Response {
    asset("font/woff2", shell::FONT)
}

async fn static_font_license() -> Response {
    asset("text/plain; charset=utf-8", shell::FONT_LICENSE)
}

#[derive(Debug, Deserialize, Default)]
struct NextQuery {
    #[serde(default)]
    next: Option<String>,
}

async fn login_page(
    State(engine): State<EngineState>,
    caller: Caller,
    Query(query): Query<NextQuery>,
) -> Response {
    let next = query.next.as_deref().and_then(local_path).unwrap_or("/");
    if session(&engine, &caller).await.is_some() {
        return redirect(next);
    }
    html_response(StatusCode::OK, pages::login(None, next))
}

async fn login_submit(State(engine): State<EngineState>, body: Bytes) -> Response {
    let form = FormData::parse(&body);
    let token = form.get("token").unwrap_or("").trim();
    let next = form.get("next").and_then(local_path).unwrap_or("/");
    match engine.authenticate_session(token).await {
        Ok(Some(_)) => {
            let mut response = redirect(next);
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
            pages::login(
                Some("Token inválido, vencido ou revogado. O token de um agente não abre esta página."),
                next,
            ),
        ),
    }
}

async fn logout(State(engine): State<EngineState>, caller: Caller) -> Response {
    let mut response = match (&caller.vouched, session(&engine, &caller).await) {
        // The next request would open again: the way out is paapeOS's.
        (Some(_), Some((principal, token))) => {
            let shell = shell_for(&engine, &caller, &principal, &token).await;
            html_response(StatusCode::OK, pages::signed_in_by_paapeos(&shell))
        }
        _ => redirect("/login"),
    };
    for name in [SESSION_COOKIE, PORTAL_COOKIE] {
        let cookie = format!("{name}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            response.headers_mut().append(SET_COOKIE, value);
        }
    }
    response
}

// ---------------------------------------------------------------------------
// The frame and the way to it
// ---------------------------------------------------------------------------

/// What the frame of a page needs. Each part is read only for who may read
/// it: a session for accounts alone sees no searches and no favorites.
async fn shell_for(
    engine: &Arc<Engine>,
    caller: &Caller,
    principal: &Principal,
    token: &str,
) -> Shell {
    let sources = engine.sources_for(principal).await.unwrap_or_default();
    let mut recent: Vec<String> = Vec::new();
    let mut saved = Vec::new();
    if principal.has(Scope::HistoryRead) {
        for entry in engine.list_history(principal, 30).await.unwrap_or_default() {
            if recent.len() < 8 && !recent.contains(&entry.request.query) {
                recent.push(entry.request.query);
            }
        }
        saved = engine
            .list_saved_searches(principal)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|search| (search.title, Ask::from_request(&search.request).href()))
            .collect();
    }
    let favorites = if principal.has(Scope::FavoritesRead) {
        engine
            .list_favorites(principal)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|view| view.favorite.listing_id)
            .collect()
    } else {
        Default::default()
    };
    let unread = if principal.has(Scope::WatchesRead) {
        engine.unread_alert_count(principal).await.ok()
    } else {
        None
    };
    // Only a person paapeOS vouched for answers requests, so only they are told.
    let waiting = match &caller.vouched {
        Some(_) => engine.waiting_count(&principal.person_id).await.ok(),
        None => None,
    };
    Shell {
        principal: principal.clone(),
        csrf: csrf_for(token),
        theme: caller
            .cookie(THEME_COOKIE)
            .and_then(|key| shell::known_theme(&key))
            .unwrap_or(shell::THEMES[0].0),
        now: engine.now(),
        unread,
        waiting,
        departments: departments(&sources)
            .into_iter()
            .map(|(tag, _)| tag)
            .collect(),
        recent,
        saved,
        names: sources
            .into_iter()
            .map(|view| (view.descriptor.id, view.descriptor.name))
            .collect(),
        favorites,
        vouched: caller.vouched.as_ref().map(|person| person.name.clone()),
        paapeos_url: caller.web.paapeos_url.clone(),
    }
}

fn searchable(view: &SourceView) -> bool {
    view.enabled && view.executable_operations.contains(&OperationName::Search)
}

/// The categories of the stores that can be searched, with those stores.
fn departments(sources: &[SourceView]) -> Vec<(String, Vec<String>)> {
    let mut tags: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
    for view in sources.iter().filter(|view| searchable(view)) {
        for tag in &view.tags {
            tags.entry(tag)
                .or_default()
                .push(view.descriptor.name.clone());
        }
    }
    tags.into_iter()
        .map(|(tag, stores)| (tag.to_owned(), stores))
        .collect()
}

/// Where a form goes back to: a path of this server and nothing else.
fn local_path(path: &str) -> Option<&str> {
    let plain = path.starts_with('/')
        && !path.starts_with("//")
        && path.len() <= 4096
        && !path.chars().any(|c| c == '\\' || c.is_control());
    plain.then_some(path)
}

/// Sends who is not signed in to do it, and back to the page they asked for.
fn to_login(caller: &Caller) -> Response {
    if caller.wants_part() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let asked = caller
        .uri
        .path_and_query()
        .map(|path| path.as_str())
        .filter(|path| *path != "/" && !path.starts_with("/ui/") && !path.starts_with("/logout"));
    match asked {
        Some(path) => {
            let next: String = url::form_urlencoded::byte_serialize(path.as_bytes()).collect();
            redirect(&format!("/login?next={next}"))
        }
        None => redirect("/login"),
    }
}

// ---------------------------------------------------------------------------
// Home and search
// ---------------------------------------------------------------------------

async fn home_page(State(engine): State<EngineState>, caller: Caller) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let sources = engine.sources_for(&principal).await.unwrap_or_default();
    let mut shelves = home::Shelves {
        past: Vec::new(),
        alerts: Vec::new(),
        drops: Vec::new(),
        favorites: Vec::new(),
        stores: departments(&sources),
        searchable: sources.iter().filter(|view| searchable(view)).count(),
        absent: engine
            .absent_stores(&principal, &[])
            .await
            .unwrap_or_default(),
        fixtures: sources
            .iter()
            .filter(|view| view.fixture)
            .map(|view| view.descriptor.name.clone())
            .collect(),
    };
    if principal.has(Scope::HistoryRead) {
        shelves.past = engine
            .past_searches(&principal, 10)
            .await
            .unwrap_or_default();
        shelves.drops = engine.price_drops(&principal, 12).await.unwrap_or_default();
    }
    if principal.has(Scope::WatchesRead) {
        shelves.alerts = engine
            .list_alerts(&principal, false, 12)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|alert| alert.card.is_some())
            .collect();
    }
    if principal.has(Scope::FavoritesRead) {
        shelves.favorites = engine
            .list_favorites(&principal)
            .await
            .unwrap_or_default()
            .into_iter()
            .take(12)
            .collect();
    }
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    html_response(StatusCode::OK, home::page(&shell, &shelves))
}

/// The results page. Its address is the whole of it, so the same address
/// serves a person without a script, one with it (`X-Part`) and a shared link.
async fn search_page(
    State(engine): State<EngineState>,
    caller: Caller,
    RawQuery(raw): RawQuery,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    if caller.is_ahead() {
        // Refused, the browser asks again when the person opens the page.
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let ask = Ask::parse(raw.as_deref().unwrap_or(""));
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    if ask.query.is_empty() {
        let sources = engine.sources_for(&principal).await.unwrap_or_default();
        let stores = departments(&sources)
            .into_iter()
            .filter(|(tag, _)| ask.refinement.is_chosen(Facet::Tag, tag))
            .flat_map(|(_, names)| names)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        return html_response(StatusCode::OK, results::start(&shell, &ask, &stores));
    }
    // Only a person starts a search: a refresh shows the one there is.
    let last = match caller.seen().is_some() {
        true => engine.last_search(&principal, &ask.query).await,
        false => Ok(None),
    };
    let run = match last {
        Ok(None) => {
            engine
                .open_search_as(&principal, &ask.query, caller.asker())
                .await
        }
        Ok(Some(run)) => Ok(run),
        Err(error) => Err(error),
    };
    let run = match run {
        Ok(run) => run,
        Err(error) => return search_failed(&shell, &error),
    };
    // The script says what its page already shows: when no other store has
    // answered since, there is nothing to draw, and nothing is.
    if let Some(seen) = caller.seen() {
        if let Ok(status) = engine.search_status(&principal, &run.id).await {
            if results::answers(&status) == seen {
                return StatusCode::NO_CONTENT.into_response();
            }
        }
    }
    // A store that answers at once is on the first page already.
    let _ = engine.wait_for_search(&run.id, FIRST_PAGE_WAIT).await;
    let found = match engine
        .results(&principal, &run, &ask.refinement, ask.order, ask.page)
        .await
    {
        Ok(found) => found,
        Err(error) => return search_failed(&shell, &error),
    };
    let markup = if caller.wants_part() {
        results::part(&shell, &ask, &found)
    } else {
        results::page(&shell, &ask, &found)
    };
    let mut response = html_response(StatusCode::OK, markup);
    response
        .headers_mut()
        .insert(VARY, HeaderValue::from_static("x-part"));
    response
}

fn search_failed(shell: &Shell, error: &shopper_engine::EngineError) -> Response {
    let (status, message) = match error.code() {
        shopper_domain::ErrorCode::InvalidRequest => (
            StatusCode::BAD_REQUEST,
            "A busca não pôde começar: nenhuma loja está ativa para busca, ou o texto é longo demais. Veja Lojas no menu da conta.",
        ),
        shopper_domain::ErrorCode::Forbidden => (
            StatusCode::FORBIDDEN,
            "Este acesso não permite buscar anúncios.",
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "A busca falhou neste servidor. Tente de novo em instantes.",
        ),
    };
    html_response(status, pages::message_page(shell, message))
}

/// The address a search had by its number: goes to the one by its words.
async fn search_by_id(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Response {
    let Some((principal, _)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let Ok(id) = shopper_domain::SearchId::parse(&id) else {
        return not_found_page("Busca não encontrada.");
    };
    match engine.search_run(&principal, &id).await {
        Ok(run) => redirect(&Ask::from_request(&run.request).href()),
        Err(_) => not_found_page("Busca não encontrada."),
    }
}

async fn ui_renew_search(
    State(engine): State<EngineState>,
    caller: Caller,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let query = form.get("q").unwrap_or("");
    if let Err(error) = engine.renew_search(&principal, query, caller.asker()).await {
        let shell = shell_for(&engine, &caller, &principal, &token).await;
        return search_failed(&shell, &error);
    }
    let back = form.get("back").and_then(local_path).map(str::to_owned);
    redirect(&back.unwrap_or_else(|| Ask::new(query).href()))
}

/// Keeps a search, or lets it go, by the address of its results.
async fn ui_saved(State(engine): State<EngineState>, caller: Caller, body: Bytes) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) || !principal.has(Scope::HistoryRead) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let back = form
        .get("back")
        .and_then(local_path)
        .unwrap_or("/")
        .to_owned();
    let ask = Ask::parse(back.split_once('?').map_or("", |(_, query)| query));
    let wanted = ask.keepable().href();
    if form.get("action") == Some("remove") {
        for search in engine
            .list_saved_searches(&principal)
            .await
            .unwrap_or_default()
        {
            if Ask::from_request(&search.request).href() == wanted {
                let _ = engine.delete_saved_search(&principal, &search.id).await;
            }
        }
    } else if !ask.query.is_empty() {
        let extra = ask.keepable().refinement.len();
        let title: String = if extra == 0 {
            ask.query.chars().take(80).collect()
        } else {
            let query: String = ask.query.chars().take(60).collect();
            format!("{query} · {}", shell::count(extra, "filtro", "filtros"))
        };
        let _ = engine
            .create_saved_search(&principal, title, ask.to_request())
            .await;
    }
    redirect(&back)
}

/// The theme of this browser; it is no secret and says nothing of a person.
async fn ui_theme(State(engine): State<EngineState>, caller: Caller, body: Bytes) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    // A script already changed the page: it needs the cookie and no page.
    let mut response = if caller.wants_part() {
        StatusCode::NO_CONTENT.into_response()
    } else {
        redirect(&came_from(&caller).unwrap_or_else(|| "/".to_owned()))
    };
    if let Some(theme) = form.get("theme").and_then(shell::known_theme) {
        let cookie =
            format!("{THEME_COOKIE}={theme}; HttpOnly; SameSite=Lax; Path=/; Max-Age=31536000");
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            response.headers_mut().insert(SET_COOKIE, value);
        }
    }
    response
}

/// The path of the page of this server that led here, when the browser says.
fn came_from(caller: &Caller) -> Option<String> {
    let referer = url::Url::parse(caller.headers.get(REFERER)?.to_str().ok()?).ok()?;
    let host = caller.headers.get(HOST)?.to_str().ok()?;
    let authority = match referer.port() {
        Some(port) => format!("{}:{port}", referer.host_str()?),
        None => referer.host_str()?.to_owned(),
    };
    if authority != host {
        return None;
    }
    let path = match referer.query() {
        Some(query) => format!("{}?{query}", referer.path()),
        None => referer.path().to_owned(),
    };
    local_path(&path).map(str::to_owned)
}

// ---------------------------------------------------------------------------
// Listing detail
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Default)]
struct LinkQuery {
    /// What became of reading its link on a device.
    #[serde(default)]
    link: Option<String>,
}

async fn listing_page(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(read): Query<LinkQuery>,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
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
    let collections = engine
        .list_collections(&principal)
        .await
        .unwrap_or_default();
    let elsewhere = engine
        .same_title_elsewhere(&principal, &detail.card)
        .await
        .unwrap_or_default();
    let seller = engine.seller_of(&principal, &listing_id).await.ok();
    let back = came_from(&caller).filter(|path| path.starts_with("/search?"));
    let by_device = engine.read_by_device(&listing_id).await;
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    html_response(
        StatusCode::OK,
        offer::page(
            &shell,
            &offer::OfferPage {
                detail: &detail,
                prices: &prices,
                collections: &collections,
                elsewhere: &elsewhere,
                seller: seller.as_ref(),
                back: back.as_deref(),
                followed: !by_device && engine.reads_one_listing(&detail.card.source_id),
                by_device,
                link: read.link.as_deref(),
            },
        ),
    )
}

async fn ui_refresh_listing(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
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

async fn favorites_page(State(engine): State<EngineState>, caller: Caller) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let favorites = engine.list_favorites(&principal).await.unwrap_or_default();
    let collections = engine
        .list_collections(&principal)
        .await
        .unwrap_or_default();
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    html_response(
        StatusCode::OK,
        pages::favorites(&shell, &favorites, &collections),
    )
}

async fn ui_favorites(State(engine): State<EngineState>, caller: Caller, body: Bytes) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let action = form.get("action").unwrap_or("add");
    let Ok(listing_id) = ListingId::parse(form.get("listing_id").unwrap_or("")) else {
        return not_found_page("Anúncio não encontrado.");
    };
    let back = form
        .get("back")
        .and_then(local_path)
        .unwrap_or("/favorites")
        .to_owned();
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
    if caller.wants_part() {
        return StatusCode::NO_CONTENT.into_response();
    }
    redirect(&back)
}

async fn ui_collections(
    State(engine): State<EngineState>,
    caller: Caller,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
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

async fn monitors_page(State(engine): State<EngineState>, caller: Caller) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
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
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    html_response(StatusCode::OK, pages::monitors(&shell, &watches, &titles))
}

async fn ui_create_watch(
    State(engine): State<EngineState>,
    caller: Caller,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let interval = parse_interval(form.get("interval_seconds").unwrap_or("3600"));
    let spec = if let Some(ask) = form.get("ask") {
        let ask = Ask::parse(ask.split_once('?').map_or("", |(_, query)| query));
        NewWatch {
            kind: WatchKind::Query,
            listing_id: None,
            query: Some(SearchRequest {
                order: SortOrder::Relevance,
                limit: Some(50),
                ..ask.to_request()
            }),
            rule: WatchRule::NewResults {
                notify_existing: false,
            },
            interval_seconds: Some(interval),
        }
    } else if form.get("kind").unwrap_or("") == "query" {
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
        let rule = match form.get("rule").unwrap_or("price_below") {
            "price_dropped" => WatchRule::PriceDropped {
                percent: form
                    .get("percent")
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(0),
            },
            "lowest_price" => WatchRule::LowestPrice,
            "back_in_stock" => WatchRule::BackInStock,
            _ => match parse_brl(form.get("target").unwrap_or("")) {
                Ok(Some(target)) => WatchRule::PriceBelow {
                    target,
                    notify_first_below: true,
                    rearm_hysteresis_bps: 0,
                },
                _ => {
                    let shell = shell_for(&engine, &caller, &principal, &token).await;
                    let message = "O monitor não foi criado: diga o valor, como 250,00.";
                    return html_response(
                        StatusCode::BAD_REQUEST,
                        pages::message_page(&shell, message),
                    );
                }
            },
        };
        NewWatch {
            kind: WatchKind::Listing,
            listing_id: Some(listing_id),
            query: None,
            rule,
            interval_seconds: Some(interval),
        }
    };
    let _ = engine.create_watch(&principal, spec).await;
    redirect("/monitors")
}

async fn ui_watch_action(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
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
    caller: Caller,
    Query(query): Query<AlertsQuery>,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let unread_only = query.unread.as_deref() == Some("1");
    let alerts = engine
        .list_alerts(&principal, unread_only, 100)
        .await
        .unwrap_or_default();
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    html_response(StatusCode::OK, pages::alerts(&shell, &alerts, unread_only))
}

async fn ui_alert_read(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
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
    caller: Caller,
    Query(filter): Query<SourceQuery>,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    let devices = devices::section(&shell, &engine, &principal);
    if caller.wants_part() {
        return html_response(StatusCode::OK, devices);
    }
    let sources = engine.sources_for(&principal).await.unwrap_or_default();
    let mut connections = Vec::new();
    if let Some(id) = engine.official_source() {
        let connection = engine.official_connection(&principal.person_id, &id).await;
        connections.extend(connection.map(|connection| (id, connection)));
    }
    html_response(
        StatusCode::OK,
        pages::sources(
            &shell,
            &sources,
            filter.tag.as_deref().filter(|tag| !tag.is_empty()),
            &connections,
            &devices,
        ),
    )
}

/// Turns every store of a group on or off.
async fn ui_source_group(
    State(engine): State<EngineState>,
    caller: Caller,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) || !principal.has(Scope::AdminSources) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let (group, tag) = (form.get("group").unwrap_or(""), form.get("tag"));
    let enabled = match form.get("action") {
        Some("enable") => true,
        Some("disable") => false,
        _ => return redirect("/sources"),
    };
    let ids: Vec<SourceId> = engine
        .list_sources()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|view| view.group() == group && (!enabled || pages::can_switch(view)))
        .filter(|view| view.matches_tags(tag.as_slice()))
        .map(|view| view.descriptor.id)
        .collect();
    let _ = engine.set_sources_enabled(&principal, &ids, enabled).await;
    redirect("/sources")
}

async fn ui_source_action(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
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
    caller: &Caller,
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
    let mut official = Vec::new();
    if let Some(id) = engine.official_source() {
        let view = engine.official_view(principal, &id).await;
        official.extend(view.ok().and_then(|view| view.account));
    }
    let shell = shell_for(engine, caller, principal, token).await;
    html_response(
        StatusCode::OK,
        pages::accounts(
            &shell,
            &accounts,
            &sources,
            &browser_sources,
            &official,
            message,
        ),
    )
}

async fn accounts_page(State(engine): State<EngineState>, caller: Caller) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &caller).await else {
        return to_login(&caller);
    };
    render_accounts(&engine, &caller, &principal, &token, None).await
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
            ), "/"),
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
    caller: Caller,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    if !signs_in_to_stores(&engine, &caller, &principal).await {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let source_id = form.get("source_id").unwrap_or("").trim();
    let api_key = form.get("api_key").unwrap_or("");
    let label = form.get("label");
    let source_id = match SourceId::parse(source_id) {
        Ok(id) => id,
        Err(_) => {
            return render_accounts(
                &engine,
                &caller,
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
            render_accounts(&engine, &caller, &principal, &token, Some(message)).await
        }
    }
}

async fn ui_account_verify(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    if !principal_can(&principal, Scope::AccountsManage) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let Ok(id) = shopper_domain::AccountId::parse(&id) else {
        return render_accounts(
            &engine,
            &caller,
            &principal,
            &token,
            Some("Conta inválida."),
        )
        .await;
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
            render_accounts(&engine, &caller, &principal, &token, Some(message)).await
        }
    }
}

async fn ui_account_revoke(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    if let Ok(id) = shopper_domain::AccountId::parse(&id) {
        let _ = engine.revoke_account(&principal, &id).await;
    }
    redirect("/accounts")
}

async fn ui_account_login_start(
    State(engine): State<EngineState>,
    caller: Caller,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    if !signs_in_to_stores(&engine, &caller, &principal).await {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let source = match SourceId::parse(form.get("source_id").unwrap_or("")) {
        Ok(id) => id,
        Err(_) => {
            return render_accounts(
                &engine,
                &caller,
                &principal,
                &token,
                Some("Origem inválida."),
            )
            .await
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
            render_accounts(&engine, &caller, &principal, &token, Some(message)).await
        }
    }
}

async fn account_login_page(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &caller).await else {
        return to_login(&caller);
    };
    if !signs_in_to_stores(&engine, &caller, &principal).await {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    if engine.browser_screenshot(&principal, &id).await.is_err() {
        return render_accounts(
            &engine,
            &caller,
            &principal,
            &token,
            Some("Sessão de login expirada ou inválida."),
        )
        .await;
    }
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    html_response(StatusCode::OK, pages::account_login(&shell, &id))
}

async fn account_login_screen(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Response {
    let Some((principal, _)) = accounts_session(&engine, &caller).await else {
        return to_login(&caller);
    };
    if !signs_in_to_stores(&engine, &caller, &principal).await {
        return StatusCode::FORBIDDEN.into_response();
    }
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
    caller: Caller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    if !signs_in_to_stores(&engine, &caller, &principal).await {
        return forbidden_page(&engine, &caller, &principal, &token).await;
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
                &caller,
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
    caller: Caller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let form = FormData::parse(&body);
    if !verify_csrf(&token, &form) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    if !principal_can(&principal, Scope::AccountsManage) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let Ok(id) = shopper_domain::AccountId::parse(&id) else {
        return render_accounts(
            &engine,
            &caller,
            &principal,
            &token,
            Some("Conta inválida."),
        )
        .await;
    };
    match engine.read_account_data(&principal, &id).await {
        Ok(data) => {
            let shell = shell_for(&engine, &caller, &principal, &token).await;
            html_response(StatusCode::OK, pages::account_data(&shell, &data))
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
            render_accounts(&engine, &caller, &principal, &token, Some(message)).await
        }
    }
}

// ---------------------------------------------------------------------------
// A store with an official API
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Default)]
struct ConnectQuery {
    #[serde(default)]
    said: Option<String>,
}

async fn connect_page(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(source): Path<String>,
    Query(query): Query<ConnectQuery>,
) -> Response {
    let Some((principal, token)) = accounts_session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let Ok(source) = SourceId::parse(&source) else {
        return not_found_page("Loja não encontrada.");
    };
    let Ok(view) = engine.official_view(&principal, &source).await else {
        return not_found_page("Esta loja não tem uma conexão oficial neste servidor.");
    };
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    html_response(
        StatusCode::OK,
        connect::page(&shell, &view, query.said.as_deref()),
    )
}

/// Who sent a form of the connection page, when it may be acted on.
async fn connect_form(
    engine: &Arc<Engine>,
    caller: &Caller,
    source: &str,
    body: &Bytes,
) -> Result<(Principal, String, SourceId, FormData), Response> {
    let Some((principal, token)) = accounts_session(engine, caller).await else {
        return Err(to_login(caller));
    };
    let form = FormData::parse(body);
    if !verify_csrf(&token, &form) {
        return Err(forbidden_page(engine, caller, &principal, &token).await);
    }
    match SourceId::parse(source) {
        Ok(source) => Ok((principal, token, source, form)),
        Err(_) => Err(not_found_page("Loja não encontrada.")),
    }
}

fn connect_said(source: &SourceId, word: &str) -> Response {
    redirect(&format!("{}?said={word}", connect::href(source)))
}

fn connect_problem(error: &shopper_engine::EngineError) -> &'static str {
    use shopper_domain::ErrorCode::*;
    match error.code() {
        PolicyBlocked => "nao-aceita",
        InvalidRequest | AuthExpired | AuthRequired => "vencida",
        _ => "fora",
    }
}

async fn ui_connect_permission(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(source): Path<String>,
    body: Bytes,
) -> Response {
    let (principal, token, source, form) =
        match connect_form(&engine, &caller, &source, &body).await {
            Ok(sent) => sent,
            Err(response) => return response,
        };
    if !principal_can(&principal, Scope::AdminSources) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let withdraw = form.get("action") == Some("withdraw");
    let day = time::Date::parse(
        form.get("granted_on").unwrap_or(""),
        &time::format_description::well_known::Iso8601::DATE,
    );
    let permission = match day {
        _ if withdraw => None,
        Ok(day) if form.get("confirm") == Some("yes") => {
            Some((form.get("reference").unwrap_or(""), day))
        }
        _ => return connect_said(&source, "dados"),
    };
    match engine
        .record_permission(&principal, &source, permission)
        .await
    {
        Ok(()) if withdraw => connect_said(&source, "retirada"),
        Ok(()) => connect_said(&source, "autorizacao"),
        Err(_) => connect_said(&source, "dados"),
    }
}

async fn ui_connect_app(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(source): Path<String>,
    body: Bytes,
) -> Response {
    let (principal, token, source, form) =
        match connect_form(&engine, &caller, &source, &body).await {
            Ok(sent) => sent,
            Err(response) => return response,
        };
    if !principal_can(&principal, Scope::AdminSources) {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let stored = engine
        .set_official_app(
            &principal,
            &source,
            form.get("client_id").unwrap_or(""),
            form.get("client_secret").unwrap_or(""),
        )
        .await;
    connect_said(
        &source,
        if stored.is_ok() {
            "aplicativo"
        } else {
            "dados"
        },
    )
}

async fn ui_connect_start(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(source): Path<String>,
    body: Bytes,
) -> Response {
    let (principal, token, source, _) = match connect_form(&engine, &caller, &source, &body).await {
        Ok(sent) => sent,
        Err(response) => return response,
    };
    if !signs_in_to_stores(&engine, &caller, &principal).await {
        return forbidden_page(&engine, &caller, &principal, &token).await;
    }
    let address = match engine.start_connection(&principal, &source).await {
        Ok(address) => address,
        Err(error) => return connect_said(&source, connect_problem(&error)),
    };
    let Ok(view) = engine.official_view(&principal, &source).await else {
        return not_found_page("Loja não encontrada.");
    };
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    html_response(StatusCode::OK, connect::leaving(&shell, &view, &address))
}

#[derive(Debug, Deserialize, Default)]
struct CallbackQuery {
    #[serde(default)]
    code: String,
    #[serde(default)]
    state: String,
    /// Set by the link of this server, so the page is shown only once.
    #[serde(default)]
    here: Option<String>,
}

async fn connect_callback(
    State(engine): State<EngineState>,
    caller: Caller,
    Path(source): Path<String>,
    Query(query): Query<CallbackQuery>,
) -> Response {
    let Ok(source) = SourceId::parse(&source) else {
        return not_found_page("Loja não encontrada.");
    };
    let Some((principal, _)) = accounts_session(&engine, &caller).await else {
        if query.here.is_some() {
            return redirect("/login");
        }
        let fields: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("code", &query.code)
            .append_pair("state", &query.state)
            .append_pair("here", "1")
            .finish();
        return html_response(
            StatusCode::OK,
            connect::returning(&format!("{}/callback?{fields}", connect::href(&source))),
        );
    };
    if query.code.is_empty() {
        return connect_said(&source, "recusada");
    }
    match engine
        .finish_connection(&principal, &source, &query.state, &query.code)
        .await
    {
        Ok(()) => connect_said(&source, "conectada"),
        Err(error) => connect_said(&source, connect_problem(&error)),
    }
}

async fn admin_page(State(engine): State<EngineState>, caller: Caller) -> Response {
    let Some((principal, token)) = session(&engine, &caller).await else {
        return to_login(&caller);
    };
    let audit = if principal_can(&principal, Scope::AdminSources) {
        engine.list_audit(&principal, 100).await.unwrap_or_default()
    } else {
        Vec::new()
    };
    let sources = engine.list_sources().await.unwrap_or_default();
    let shell = shell_for(&engine, &caller, &principal, &token).await;
    let erases = principal_can(&principal, Scope::AdminSources) && caller.asker() == Asker::Person;
    html_response(
        StatusCode::OK,
        pages::admin(&shell, &audit, &sources, erases),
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

async fn forbidden_page(
    engine: &Arc<Engine>,
    caller: &Caller,
    principal: &Principal,
    token: &str,
) -> Response {
    let shell = shell_for(engine, caller, principal, token).await;
    html_response(
        StatusCode::FORBIDDEN,
        pages::message_page(
            &shell,
            "Nada foi alterado: o formulário expirou ou este acesso não permite a ação. Recarregue a página e tente de novo.",
        ),
    )
}
