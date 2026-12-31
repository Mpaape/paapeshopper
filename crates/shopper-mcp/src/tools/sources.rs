use super::*;

use shopper_domain::SourceId;

pub(super) fn specs() -> Vec<Spec> {
    vec![
        Spec {
            name: "list_sources",
            title: "List sources",
            description: "List registered marketplace sources with declared operations, policy state, effective enabled state and health. `answers_tools` says whether search_listings reaches the store; `only_on_page` marks a store that is read by an Android of the person, and only when the person searches on the page. Catalog entries that are not authorized are shown as blocked, never executable.",
            scope: Scope::SourcesRead, read_only: true, destructive: false, idempotent: true, open_world: false,
            input: json!({
                "type": "object",
                "properties": {
                    "group": { "type": "string", "description": "Optional kind filter: marketplace, classifieds, retail, auction, comparator, b2b, specialized" },
                    "tags": {"type":"array","items":{"type":"string"},"description":"Match any exact store tag, e.g. Games or Informática"},
                    "capability": { "type": "string", "description": "Optional operation filter, e.g. search or get_listing" }
                },
                "additionalProperties": false
            }),
        },
        Spec {
            name: "marketplace_status",
            title: "Check marketplace search availability",
            description: "Check a registered marketplace for the caller. Reports search policy, last search health and Android connectivity when assigned. Connectivity alone does not confirm a signed-in session, and a store read by an Android answers only a search the person makes on the page: `answers_tools` is false for it.",
            scope: Scope::SourcesRead, read_only: true, destructive: false, idempotent: true, open_world: false,
            input: json!({"type":"object","properties":{"source":{"type":"string"}},"required":["source"],"additionalProperties":false}),
        },
        Spec {
            name: "get_store_capabilities",
            title: "What a store allows",
            description: "For one store, the way there is for each action (search, seller, delivery, questions, purchases, sales, ask, answer, message, advertise, buy): public_page, official_api, device, by_hand, forbidden or unverified, with what it needs, what the terms of the store say and the day they were read. A way is not a tool: what this server can do is in tools/list. Tell the person what is by_hand; never look for another way around forbidden or unverified.",
            scope: Scope::SourcesRead, read_only: true, destructive: false, idempotent: true, open_world: false,
            input: json!({"type":"object","properties":{"source":{"type":"string","description":"Store id, as in list_sources or the catalog, e.g. olx"}},"required":["source"],"additionalProperties":false}),
        },
    ]
}

#[derive(Deserialize)]
struct ListSourcesArgs {
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    capability: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MarketplaceArgs {
    source: SourceId,
}

pub(super) async fn get_store_capabilities(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let args: MarketplaceArgs = parse_args(arguments)?;
    let store = engine.store_capabilities(principal, &args.source).await?;
    let checked = match &store.checked_on {
        Some(day) => format!("terms read on {day}"),
        None => "nobody has read its terms here".to_owned(),
    };
    let summary = format!("{}: {checked}", store.name);
    Ok(ok(serde_json::to_value(store)?, summary))
}

pub(super) async fn marketplace_status(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let args: MarketplaceArgs = parse_args(arguments)?;
    let Some(view) = engine
        .sources_for(principal)
        .await?
        .into_iter()
        .find(|v| v.descriptor.id == args.source)
    else {
        return Ok(ok(
            json!({"source":args.source,"state":"not_registered"}),
            "Loja sem adaptador registrado.",
        ));
    };
    let search = view
        .descriptor
        .operations
        .iter()
        .find(|op| op.operation.as_str() == "search");
    let android = if view.enabled {
        engine.android_reachable(principal, &args.source)
    } else {
        None
    };
    let state = match (view.authorized, view.enabled, search, android) {
        (false, _, _, _) => "blocked",
        (_, false, _, _) => "disabled",
        (_, _, None, _) => "unsupported",
        (_, _, _, Some(false)) => "android_unavailable",
        (_, _, _, Some(true)) => "android_online",
        (_, _, Some(op), None) if op.auth.requires_account() => "account_required",
        _ => "enabled",
    };
    let health = view
        .health
        .iter()
        .find(|h| h.operation.as_str() == "search");
    let answers_tools = engine
        .stores_for_tools(principal)
        .await?
        .contains(&args.source);
    let only_on_page = view.enabled && android.is_some() && !answers_tools;
    Ok(ok(
        json!({"source":args.source,"state":state,"last_search_health":health.map(|h| h.state),
        "last_error_code":health.and_then(|h| h.last_error_code),
        "answers_tools":answers_tools,"only_on_page":only_on_page}),
        if only_on_page {
            format!(
                "{}: {state}. It answers only a search the person makes on the page; no tool reaches it.",
                args.source
            )
        } else {
            format!("{}: {state}", args.source)
        },
    ))
}

pub(super) async fn list_sources(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let args: ListSourcesArgs = parse_args(arguments)?;
    let tags: Vec<_> = args.tags.iter().map(String::as_str).collect();
    let mut sources = Vec::new();
    let reached = engine.stores_for_tools(principal).await?;
    let mut on_page = Vec::new();
    for view in engine.sources_for(principal).await? {
        if !view.matches_tags(&tags) {
            continue;
        }
        let kind = serde_json::to_value(view.descriptor.kind)?;
        if let Some(group) = &args.group {
            if kind.as_str() != Some(group.as_str()) {
                continue;
            }
        }
        if let Some(capability) = &args.capability {
            let matches = view
                .descriptor
                .operations
                .iter()
                .any(|op| op.operation.as_str() == capability.as_str());
            if !matches {
                continue;
            }
        }
        let operations: Vec<Value> = view
            .descriptor
            .operations
            .iter()
            .map(|op| {
                json!({
                    "operation": op.operation.as_str(),
                    "auth": op.auth,
                    "filters": op.filters.iter().map(|f| f.as_str()).collect::<Vec<_>>(),
                    "orders": op.orders,
                    "currencies": op.currencies.iter().map(|c| c.code().to_owned()).collect::<Vec<_>>(),
                    "pagination": op.pagination,
                    "max_pages": op.max_pages,
                })
            })
            .collect();
        let answers_tools = reached.contains(&view.descriptor.id);
        let only_on_page = view.enabled
            && !answers_tools
            && engine
                .android_reachable(principal, &view.descriptor.id)
                .is_some();
        if only_on_page {
            on_page.push(view.descriptor.name.clone());
        }
        sources.push(json!({
            "id": view.descriptor.id,
            "name": view.descriptor.name,
            "version": view.descriptor.version,
            "kind": kind,
            "tags": view.tags,
            "domains": view.descriptor.domains,
            "enabled": view.enabled,
            "answers_tools": answers_tools,
            "only_on_page": only_on_page,
            "authorized": view.authorized,
            "fixture": view.fixture,
            "operations": operations,
            "executable_operations": view.executable_operations.iter().map(|o| o.as_str()).collect::<Vec<_>>(),
            "health": view.health,
        }));
    }
    let count = sources.len();
    let mut summary = format!("{count} source(s)");
    if !on_page.is_empty() {
        summary.push_str(&format!(
            ". Answered only when the person searches on the page, never through a tool: {}",
            on_page.join(", ")
        ));
    }
    Ok(ok(json!({ "sources": sources }), summary))
}
