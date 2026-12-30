//! Shop platforms several stores share. A store on one of them needs only its
//! names and domains in its manifest; the operations come from here.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::manifest::{RawField, RawOperation};

const DEFAULT_PAGE_SIZE: u16 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformKind {
    VtexCatalog,
    VtexSearch,
    Woocommerce,
    OracleCommerce,
}

impl PlatformKind {
    fn template(self) -> &'static str {
        match self {
            Self::VtexCatalog => include_str!("../platforms/vtex_catalog.yaml"),
            Self::VtexSearch => include_str!("../platforms/vtex_search.yaml"),
            Self::Woocommerce => include_str!("../platforms/woocommerce.yaml"),
            Self::OracleCommerce => include_str!("../platforms/oracle_commerce.yaml"),
        }
    }

    /// Hosts the platform itself serves pictures from.
    pub fn image_domains(self) -> &'static [&'static str] {
        match self {
            Self::VtexCatalog | Self::VtexSearch => &["vtexassets.com", "vteximg.com.br"],
            Self::Woocommerce | Self::OracleCommerce => &[],
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawPlatform {
    pub kind: PlatformKind,
    /// Where the store lives inside its domain, such as `/br`.
    #[serde(default)]
    pub root: String,
    /// Address of a product page; `/{native_id}/p` when it is not said.
    #[serde(default)]
    pub product_path: Option<String>,
    /// Listings asked of one page. A store that answers a lot for each
    /// product is asked for fewer.
    #[serde(default)]
    pub page_size: Option<u16>,
    /// Whether one listing can be read by itself; some stores answer only
    /// searches.
    #[serde(default = "yes")]
    pub detail: bool,
    /// Where a VTEX store takes the words. Some refuse a space in `ft=` and
    /// take it in the path, which the platform documents as well.
    #[serde(default)]
    pub words_in: WordsIn,
    /// Which name says what is sold, where the platform has two.
    #[serde(default)]
    pub title_from: NamedBy,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WordsIn {
    #[default]
    Query,
    Path,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NamedBy {
    #[default]
    Product,
    Sku,
}

/// The fields of a product page read from what it says of itself.
pub(crate) fn product_page_fields() -> Result<BTreeMap<String, RawField>, String> {
    serde_yaml_ng::from_str(include_str!("../platforms/product_page.yaml"))
        .map_err(|e| format!("product page template: {e}"))
}

/// Writes the operations of a store from the ones of its platform.
pub fn operations(shared: &RawPlatform) -> Result<BTreeMap<String, RawOperation>, String> {
    let plain = |text: &str| {
        text.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.'))
    };
    let root = shared.root.as_str();
    if !root.is_empty() && (!root.starts_with('/') || root.ends_with('/') || !plain(root)) {
        return Err("root starts with / and does not end with it, such as /br".into());
    }
    let product_path = match &shared.product_path {
        Some(path) => path.clone(),
        None => format!("{root}/{{native_id}}/p"),
    };
    if !product_path.starts_with('/') || !plain(&product_path.replace("{native_id}", "")) {
        return Err("product_path starts with / and has {native_id}".into());
    }
    let page_size = shared.page_size.unwrap_or(DEFAULT_PAGE_SIZE);
    if !(1..=50).contains(&page_size) {
        return Err("page_size must be between 1 and 50".into());
    }
    let text = shared
        .kind
        .template()
        .replace("{root}", root)
        .replace("{product_path}", &product_path)
        .replace(
            "{title_from}",
            match shared.title_from {
                NamedBy::Product => "product",
                NamedBy::Sku => "sku",
            },
        )
        .replace("{page_size}", &page_size.to_string())
        .replace("{last}", &(page_size - 1).to_string());
    let mut value: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&text).map_err(|e| format!("platform template: {e}"))?;
    value
        .apply_merge()
        .map_err(|e| format!("platform template: {e}"))?;
    let mut operations: BTreeMap<String, RawOperation> =
        serde_yaml_ng::from_value(value).map_err(|e| format!("platform template: {e}"))?;
    if shared.words_in == WordsIn::Path {
        let only_vtex = "words_in is only for the catalogue of VTEX";
        let search = operations.get_mut("search").ok_or(only_vtex)?;
        search.request.query.remove("ft").ok_or(only_vtex)?;
        search.request.path.push_str("/{query}");
    }
    if !shared.detail {
        operations.remove("get_listing");
    }
    Ok(operations)
}
