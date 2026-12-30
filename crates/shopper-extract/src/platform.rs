//! Shop platforms several stores share. A store on one of them needs only its
//! names and domains in its manifest; the operations come from here.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::manifest::RawOperation;

const DEFAULT_PAGE_SIZE: u16 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformKind {
    VtexCatalog,
    VtexSearch,
    Woocommerce,
}

impl PlatformKind {
    fn template(self) -> &'static str {
        match self {
            Self::VtexCatalog => include_str!("../platforms/vtex_catalog.yaml"),
            Self::VtexSearch => include_str!("../platforms/vtex_search.yaml"),
            Self::Woocommerce => include_str!("../platforms/woocommerce.yaml"),
        }
    }

    /// Hosts the platform itself serves pictures from.
    pub fn image_domains(self) -> &'static [&'static str] {
        match self {
            Self::VtexCatalog | Self::VtexSearch => &["vtexassets.com", "vteximg.com.br"],
            Self::Woocommerce => &[],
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
        .replace("{page_size}", &page_size.to_string())
        .replace("{last}", &(page_size - 1).to_string());
    let mut value: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&text).map_err(|e| format!("platform template: {e}"))?;
    value
        .apply_merge()
        .map_err(|e| format!("platform template: {e}"))?;
    serde_yaml_ng::from_value(value).map_err(|e| format!("platform template: {e}"))
}
