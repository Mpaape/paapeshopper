//! What a results page shows, as its address says it. Every filter, the order
//! and the layout live there: going back works, and a link can be shared.

use shopper_domain::facets::{Facet, Refinement, UNKNOWN};
use shopper_domain::search::{SearchFilters, SearchRequest, SortOrder, MAX_LIMIT, MAX_QUERY_CHARS};
use shopper_domain::{Condition, Money, SourceId};
use url::form_urlencoded;

use crate::parse_brl;

const PATH_AND_MARK: &str = "/search?";
const MAX_CHOICES: usize = 80;
const MAX_VALUE_CHARS: usize = 160;

#[derive(Debug, Clone, Default)]
pub struct Ask {
    pub query: String,
    pub refinement: Refinement,
    pub order: SortOrder,
    pub list: bool,
    pub page: usize,
    /// What was typed, when it could not be used.
    pub price_problem: Option<PriceProblem>,
}

#[derive(Debug, Clone)]
pub struct PriceProblem {
    pub min: String,
    pub max: String,
    pub message: String,
}

pub const ORDERS: [(SortOrder, &str, &str); 4] = [
    (SortOrder::Relevance, "relevance", "Mais relevantes"),
    (SortOrder::PriceAsc, "price_asc", "Menor preço"),
    (SortOrder::PriceDesc, "price_desc", "Maior preço"),
    (SortOrder::Newest, "newest", "Mais recentes"),
];

impl Ask {
    pub fn new(query: &str) -> Self {
        Self {
            query: query.to_owned(),
            ..Default::default()
        }
    }

    pub fn parse(raw: &str) -> Self {
        let mut ask = Self::default();
        let (mut min, mut max) = (String::new(), String::new());
        let mut choices = 0;
        for (key, value) in form_urlencoded::parse(raw.as_bytes()) {
            let value: String = value.trim().chars().take(MAX_QUERY_CHARS).collect();
            if value.is_empty() {
                continue;
            }
            match key.as_ref() {
                "q" => ask.query = value.split_whitespace().collect::<Vec<_>>().join(" "),
                "min" => min = value,
                "max" => max = value,
                "sort" => ask.order = SortOrder::parse(&value).unwrap_or_default(),
                "view" => ask.list = value == "list",
                "words" => ask.refinement.part_of_words = value == "part",
                "page" => ask.page = value.parse().unwrap_or(1),
                name => {
                    if let Some(facet) = Facet::parse(name) {
                        choices += 1;
                        if choices <= MAX_CHOICES && value.chars().count() <= MAX_VALUE_CHARS {
                            ask.refinement
                                .chosen
                                .entry(facet)
                                .or_default()
                                .insert(value);
                        }
                    }
                }
            }
        }
        ask.page = ask.page.max(1);
        let problem = match (parse_brl(&min), parse_brl(&max)) {
            (Ok(from), Ok(to)) => {
                let crossed =
                    matches!((&from, &to), (Some(a), Some(b)) if a.minor_units() > b.minor_units());
                if crossed {
                    Some("O preço mínimo é maior que o máximo.".to_owned())
                } else {
                    ask.refinement.min_price = from;
                    ask.refinement.max_price = to;
                    None
                }
            }
            _ => Some("Preço não entendido. Escreva como 1.099,90.".to_owned()),
        };
        ask.price_problem = problem.map(|message| PriceProblem { min, max, message });
        ask
    }

    pub fn href(&self) -> String {
        let mut out = form_urlencoded::Serializer::for_suffix(
            String::from(PATH_AND_MARK),
            PATH_AND_MARK.len(),
        );
        if !self.query.is_empty() {
            out.append_pair("q", &self.query);
        }
        for (facet, values) in &self.refinement.chosen {
            for value in values {
                out.append_pair(facet.as_str(), value);
            }
        }
        if let Some(min) = &self.refinement.min_price {
            out.append_pair("min", &price_text(min));
        }
        if let Some(max) = &self.refinement.max_price {
            out.append_pair("max", &price_text(max));
        }
        if self.refinement.part_of_words {
            out.append_pair("words", "part");
        }
        if self.order != SortOrder::Relevance {
            if let Some((_, name, _)) = ORDERS.iter().find(|(order, ..)| *order == self.order) {
                out.append_pair("sort", name);
            }
        }
        if self.list {
            out.append_pair("view", "list");
        }
        if self.page > 1 {
            out.append_pair("page", &self.page.to_string());
        }
        out.finish()
    }

    /// The same page with one thing changed, from its first page.
    fn with(&self, change: impl FnOnce(&mut Self)) -> Self {
        let mut next = self.clone();
        next.page = 1;
        next.price_problem = None;
        change(&mut next);
        next
    }

    pub fn toggled(&self, facet: Facet, value: &str) -> Self {
        self.with(|next| next.refinement.toggle(facet, value))
    }

    pub fn priced(&self, min: Option<Money>, max: Option<Money>) -> Self {
        self.with(|next| {
            next.refinement.min_price = min;
            next.refinement.max_price = max;
        })
    }

    /// With the listings that have only part of the words, or without them.
    pub fn with_part_of_words(&self, shown: bool) -> Self {
        self.with(|next| next.refinement.part_of_words = shown)
    }

    pub fn ordered(&self, order: SortOrder) -> Self {
        self.with(|next| next.order = order)
    }

    pub fn cleared(&self) -> Self {
        self.with(|next| next.refinement = Refinement::default())
    }

    pub fn laid_out(&self, list: bool) -> Self {
        let mut next = self.clone();
        next.list = list;
        next
    }

    pub fn at_page(&self, page: usize) -> Self {
        let mut next = self.clone();
        next.page = page;
        next
    }

    /// The search a store is asked for, with what a saved search or a monitor
    /// can hold of the choices.
    pub fn to_request(&self) -> SearchRequest {
        let chosen = |facet| {
            self.refinement
                .chosen
                .get(&facet)
                .into_iter()
                .flatten()
                .filter(|value| *value != UNKNOWN)
        };
        SearchRequest {
            query: self.query.clone(),
            sources: chosen(Facet::Store)
                .filter_map(|id| SourceId::parse(id).ok())
                .collect(),
            filters: SearchFilters {
                min_price: self.refinement.min_price.clone(),
                max_price: self.refinement.max_price.clone(),
                conditions: chosen(Facet::Condition)
                    .filter_map(|value| Condition::parse_canonical(value))
                    .collect(),
                sellers: chosen(Facet::Seller).cloned().collect(),
                ..Default::default()
            },
            order: self.order,
            limit: Some(MAX_LIMIT),
        }
    }

    pub fn from_request(request: &SearchRequest) -> Self {
        let mut ask = Self::new(&request.query);
        ask.order = request.order;
        ask.refinement.min_price = request.filters.min_price.clone();
        ask.refinement.max_price = request.filters.max_price.clone();
        let choices = request
            .sources
            .iter()
            .map(|id| (Facet::Store, id.to_string()))
            .chain(
                request
                    .filters
                    .conditions
                    .iter()
                    .map(|condition| (Facet::Condition, condition.as_str().to_owned())),
            )
            .chain(
                request
                    .filters
                    .sellers
                    .iter()
                    .map(|seller| (Facet::Seller, seller.clone())),
            );
        for (facet, value) in choices {
            ask.refinement
                .chosen
                .entry(facet)
                .or_default()
                .insert(value);
        }
        ask
    }

    /// The part of the page a saved search or a monitor holds.
    pub fn keepable(&self) -> Self {
        Self::from_request(&self.to_request())
    }

    /// Everything but the price, as the hidden fields of the price form.
    pub fn fields_besides_price(&self) -> Vec<(String, String)> {
        let bare = self.priced(None, None);
        let href = bare.href();
        let raw = href.split_once('?').map_or("", |(_, query)| query);
        form_urlencoded::parse(raw.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }
}

/// The amount as a person types it, with no thousands separator.
pub fn price_text(money: &Money) -> String {
    let units = money.minor_units();
    if units % 100 == 0 {
        (units / 100).to_string()
    } else {
        format!("{},{:02}", units / 100, units % 100)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_says_the_whole_page_and_reads_back_the_same() {
        let raw = "q=snes++original&store=loja-a&store=loja-b&condition=used&min=99,90&max=1.099&words=part&sort=price_asc&view=list&page=3";
        let ask = Ask::parse(raw);
        assert_eq!(ask.query, "snes original");
        assert_eq!(ask.refinement.len(), 4);
        let href = ask.href();
        assert_eq!(
            href,
            "/search?q=snes+original&store=loja-a&store=loja-b&condition=used&min=99%2C90&max=1099&words=part&sort=price_asc&view=list&page=3"
        );
        assert_eq!(Ask::parse(href.split_once('?').unwrap().1).href(), href);
        // A change goes back to the first page and keeps the rest.
        let fewer = ask.toggled(Facet::Store, "loja-a");
        assert_eq!(fewer.page, 1);
        assert!(!fewer.href().contains("loja-a"));
        assert!(fewer.href().contains("sort=price_asc"));
        assert_eq!(
            ask.cleared().href(),
            "/search?q=snes+original&sort=price_asc&view=list"
        );
    }

    #[test]
    fn a_price_that_cannot_be_used_says_so_and_filters_nothing() {
        for raw in ["q=a&min=abc", "q=a&min=200&max=100"] {
            let ask = Ask::parse(raw);
            assert!(ask.price_problem.is_some(), "{raw}");
            assert!(ask.refinement.is_empty());
        }
        let ask = Ask::parse("q=a&nothing=1&condition=&page=x");
        assert_eq!(ask.href(), "/search?q=a");
        assert!(ask.price_problem.is_none());
    }
}
