use super::*;
use shopper_domain::ports::Favorite;
use shopper_domain::{CollectionId, ListingId};

pub(super) fn specs() -> Vec<Spec> {
    vec![
        Spec {
            name: "list_favorites",
            title: "List favorites",
            description: "List the caller's favorites, optionally restricted to one collection, with current listing cards. Paginated by offset cursor.",
            scope: Scope::FavoritesRead, read_only: true, destructive: false, idempotent: true, open_world: false,
            input: json!({
                "type": "object",
                "properties": {
                    "collection": { "type": "string" },
                    "cursor": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                },
                "additionalProperties": false
            }),
        },
        Spec {
            name: "add_favorite",
            title: "Add favorite",
            description: "Add a listing to the caller's favorites, optionally into one of their collections. Idempotent by listing and by idempotency_key.",
            scope: Scope::FavoritesWrite, read_only: false, destructive: false, idempotent: true, open_world: false,
            input: json!({
                "type": "object",
                "properties": {
                    "listing_id": { "type": "string" },
                    "collection": { "type": "string" },
                    "note": { "type": "string", "maxLength": 500 },
                    "idempotency_key": idempotency_prop()
                },
                "required": ["listing_id", "idempotency_key"],
                "additionalProperties": false
            }),
        },
        Spec {
            name: "remove_favorite",
            title: "Remove favorite",
            description: "Remove a listing from the caller's favorites. Destructive for the favorite only; the observed listing is kept.",
            scope: Scope::FavoritesWrite, read_only: false, destructive: true, idempotent: true, open_world: false,
            input: json!({
                "type": "object",
                "properties": {
                    "listing_id": { "type": "string" },
                    "idempotency_key": idempotency_prop()
                },
                "required": ["listing_id", "idempotency_key"],
                "additionalProperties": false
            }),
        },
    ]
}

#[derive(Deserialize)]
struct ListFavoritesArgs {
    #[serde(default)]
    collection: Option<CollectionId>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<u16>,
}

#[derive(Deserialize)]
struct AddFavoriteArgs {
    listing_id: ListingId,
    #[serde(default)]
    collection: Option<CollectionId>,
    #[serde(default)]
    note: Option<String>,
    idempotency_key: String,
}

#[derive(Deserialize)]
struct RemoveFavoriteArgs {
    listing_id: ListingId,
    idempotency_key: String,
}

pub(super) async fn list_favorites(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let args: ListFavoritesArgs = parse_args(arguments)?;
    let mut items: Vec<Value> = Vec::new();
    if let Some(collection) = &args.collection {
        let cards = engine.list_collection_cards(principal, collection).await?;
        let favorites = engine.list_favorites(principal).await?;
        for card in cards {
            if let Some(view) = favorites
                .iter()
                .find(|f| f.favorite.listing_id == card.listing_id)
            {
                items.push(json!({ "favorite": view.favorite, "card": card }));
            }
        }
    } else {
        for view in engine.list_favorites(principal).await? {
            items.push(serde_json::to_value(view)?);
        }
    }
    let page = paginate(items, args.cursor.as_deref(), args.limit)?;
    let count = page["items"].as_array().map_or(0, Vec::len);
    Ok(ok(page, format!("{count} favorite(s)")))
}

pub(super) async fn add_favorite(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let body = arguments.clone();
    let args: AddFavoriteArgs = parse_args(arguments)?;
    let key = args.idempotency_key.clone();
    let listing_id = args.listing_id;
    let collection = args.collection;
    let note = args.note;
    let (_, favorite) = engine
        .idempotent::<Favorite, _, _>(
            &principal.person_id,
            "mcp_add_favorite",
            Some(&key),
            &body,
            || async {
                let favorite = engine
                    .add_favorite(principal, &listing_id, note.clone())
                    .await?;
                if let Some(collection_id) = &collection {
                    engine
                        .add_collection_item(principal, collection_id, &listing_id)
                        .await?;
                }
                Ok((201, favorite))
            },
        )
        .await?;
    let value = serde_json::to_value(&favorite)?;
    Ok(ok(value, "favorite saved"))
}

pub(super) async fn remove_favorite(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let body = arguments.clone();
    let args: RemoveFavoriteArgs = parse_args(arguments)?;
    let key = args.idempotency_key.clone();
    let listing_id = args.listing_id;
    let (_, removed) = engine
        .idempotent::<bool, _, _>(
            &principal.person_id,
            "mcp_remove_favorite",
            Some(&key),
            &body,
            || async {
                let removed = engine.remove_favorite(principal, &listing_id).await?;
                Ok((200, removed))
            },
        )
        .await?;
    Ok(ok(
        json!({ "listing_id": listing_id, "removed": removed }),
        if removed.as_bool() == Some(true) {
            "favorite removed"
        } else {
            "favorite was not present"
        },
    ))
}
