use super::*;

pub(super) fn specs() -> Vec<Spec> {
    vec![Spec {
        name: "list_alerts",
        title: "List alerts",
        description:
            "List the caller's alert occurrences (watch matches) with listing card and read state.",
        scope: Scope::WatchesRead,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: json!({
            "type": "object",
            "properties": {
                "unread": { "type": "boolean" },
                "cursor": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
            },
            "additionalProperties": false
        }),
    }]
}

#[derive(Deserialize)]
struct ListAlertsArgs {
    #[serde(default)]
    unread: Option<bool>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<u16>,
}

pub(super) async fn list_alerts(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let args: ListAlertsArgs = parse_args(arguments)?;
    let unread_only = args.unread.unwrap_or(false);
    let alerts = engine.list_alerts(principal, unread_only, 500).await?;
    let items: Vec<Value> = alerts
        .into_iter()
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()?;
    let mut page = paginate(items, args.cursor.as_deref(), args.limit)?;
    let unread = engine.unread_alert_count(principal).await?;
    page["unread"] = json!(unread);
    let count = page["items"].as_array().map_or(0, Vec::len);
    Ok(ok(page, format!("{count} alert(s); {unread} unread")))
}
