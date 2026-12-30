//! The descriptions of the applications: what to open, how a card and each
//! of its parts are recognised, and what tells that a person is needed.

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use regex::{Captures, Regex};
use serde::Deserialize;
use shopper_domain::normalize::matching_key;
use shopper_domain::SourceId;

use crate::screen::{Node, Screen};

const SHIPPED: [&str; 2] = [
    include_str!("../apps/mercado-livre.yaml"),
    include_str!("../apps/aliexpress.yaml"),
];

/// What may stay as it is in the address of a search.
const KEPT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'.').remove(b'_');

#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "String")]
pub struct Pattern(Regex);

impl TryFrom<String> for Pattern {
    type Error = regex::Error;
    fn try_from(text: String) -> Result<Self, Self::Error> {
        Regex::new(&text).map(Self)
    }
}

impl Pattern {
    pub fn is_in(&self, text: &str) -> bool {
        self.0.is_match(text)
    }
}

impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_str() == other.0.as_str()
    }
}

/// How one node is recognised: everything stated must match. The value is
/// the first group of the pattern of the text or of the description, or all
/// that matched when it has no group.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Where {
    pub class: Option<String>,
    pub id: Option<Pattern>,
    pub package: Option<String>,
    pub text: Option<Pattern>,
    pub described: Option<Pattern>,
    /// Inside a node with such a name.
    pub inside: Option<Pattern>,
    /// Not inside a node with such a name.
    pub outside: Option<Pattern>,
}

impl Where {
    fn captures<'n>(&self, node: &'n Node) -> Option<Option<Captures<'n>>> {
        let named = |pattern: &Option<Pattern>, value: &str| {
            pattern.as_ref().is_none_or(|p| p.0.is_match(value))
        };
        if self
            .class
            .as_ref()
            .is_some_and(|class| *class != node.class)
            || self
                .package
                .as_ref()
                .is_some_and(|package| *package != node.package)
            || !named(&self.id, &node.id)
            || self
                .inside
                .as_ref()
                .is_some_and(|p| !node.within.iter().any(|name| p.0.is_match(name)))
            || self
                .outside
                .as_ref()
                .is_some_and(|p| node.within.iter().any(|name| p.0.is_match(name)))
        {
            return None;
        }
        let mut value = None;
        for (pattern, text) in [(&self.text, &node.text), (&self.described, &node.described)] {
            if let Some(pattern) = pattern {
                let found = pattern.0.captures(text)?;
                // A pattern with a group is the one that says the value.
                if value.is_none() || found.len() > 1 {
                    value = Some(found);
                }
            }
        }
        Some(value)
    }

    pub fn matches(&self, node: &Node) -> bool {
        self.captures(node).is_some()
    }

    /// The parts a node states; `None` when it is not such a node, or when
    /// the group that has the value took no part in the match.
    pub fn parts(&self, node: &Node) -> Option<Vec<String>> {
        let Some(found) = self.captures(node)? else {
            let whole = if node.text.is_empty() {
                &node.described
            } else {
                &node.text
            };
            return (!whole.is_empty()).then(|| vec![whole.clone()]);
        };
        if found.len() == 1 {
            return Some(vec![found[0].to_owned()]);
        }
        found
            .iter()
            .skip(1)
            .map(|group| group.map(|group| group.as_str().trim().to_owned()))
            .collect()
    }

    pub fn value(&self, node: &Node) -> Option<String> {
        self.parts(node)?.into_iter().next()
    }

    pub fn find<'s>(&self, screen: &'s Screen) -> Option<&'s Node> {
        screen.nodes.iter().find(|node| self.matches(node))
    }
}

/// How each part of a card is recognised. The first way that finds
/// something decides.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parts {
    pub picture: Vec<Where>,
    pub title: Vec<Where>,
    /// The price of the offer. Of several in a card, the highest on the
    /// screen: applications put other ways to buy below it.
    pub price: Vec<Where>,
    /// On what the price depends, such as a way to pay.
    #[serde(default)]
    pub price_note: Vec<Where>,
    /// The note of a price that holds only for a payment by Pix.
    #[serde(default)]
    pub pix: Option<Pattern>,
    /// The note of a price that needs a coupon.
    #[serde(default)]
    pub coupon: Option<Pattern>,
    #[serde(default)]
    pub before: Vec<Where>,
    /// Two groups: how many, and how much each.
    #[serde(default)]
    pub installments: Vec<Where>,
    #[serde(default)]
    pub other_price: Vec<Where>,
    #[serde(default)]
    pub rating: Vec<Where>,
    #[serde(default)]
    pub sold: Vec<Where>,
    #[serde(default)]
    pub official_store: Vec<Where>,
    #[serde(default)]
    pub free_delivery: Vec<Where>,
    /// All that match are kept, in the order of the screen.
    #[serde(default)]
    pub delivery: Vec<Where>,
    #[serde(default)]
    pub sponsored: Vec<Where>,
    /// From here down the card tells of another offer.
    #[serde(default)]
    pub until: Vec<Where>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Signals {
    pub signed_out: Vec<Where>,
    pub challenge: Vec<Where>,
    pub empty: Vec<Where>,
}

/// One touch on the way to the link. `with` must be on the same screen: a
/// word alone could be a button of something else.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub tap: Where,
    pub with: Where,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkWay {
    /// The title on the page of the offer; it must be the one of the card.
    pub page: Where,
    pub steps: Vec<Step>,
    /// Where the address is then written.
    pub address: Where,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    pub id: SourceId,
    pub name: String,
    pub package: String,
    /// True once somebody compared what it reads with the screen of a real
    /// device. Until then the shop does not search in it.
    pub proven: bool,
    /// `{words}` is the place of the words.
    pub search: String,
    /// What joins the words in the address.
    pub join: String,
    /// The node that repeats the words asked. A list below other words is
    /// not read: it is of the search before.
    pub words: Where,
    pub list: Where,
    pub card: Where,
    /// What lies over the list, such as a bar at the foot of the screen.
    #[serde(default)]
    pub covers: Vec<Where>,
    pub parts: Parts,
    #[serde(default)]
    pub signals: Signals,
    #[serde(default)]
    pub link: Option<LinkWay>,
}

/// Letters and digits only: what is left when an application changes the
/// spaces and the dashes of a search.
pub fn bare(words: &str) -> String {
    matching_key(words)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

impl App {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let app: Self = serde_yaml_ng::from_str(text)?;
        anyhow::ensure!(
            app.search.starts_with("https://") && app.search.contains("{words}"),
            "the address of the search must be https and have a place for the words"
        );
        Ok(app)
    }

    /// The address of a search. What would change the address itself becomes
    /// a space; accents are kept, encoded.
    pub fn search_url(&self, words: &str) -> String {
        let words: String = words
            .chars()
            .map(|c| match c {
                '/' | '\\' | '?' | '#' | '%' | '&' | '"' | '\'' | '<' | '>' | '|' => ' ',
                c if c.is_control() => ' ',
                c => c,
            })
            .collect();
        let encoded = words
            .split_whitespace()
            .map(|word| utf8_percent_encode(word, KEPT).to_string())
            .collect::<Vec<_>>()
            .join(&self.join);
        self.search.replace("{words}", &encoded)
    }

    /// Whether the screen says it is about these words. `None` when it does
    /// not say what it is about.
    pub fn is_about(&self, screen: &Screen, words: &str) -> Option<bool> {
        let shown = self.words.value(self.words.find(screen)?)?;
        Some(bare(&shown) == bare(words))
    }

    pub fn cards(&self, screen: &Screen) -> Vec<usize> {
        (0..screen.nodes.len())
            .filter(|at| self.card.matches(&screen.nodes[*at]))
            .collect()
    }
}

/// The descriptions this version of the program has.
pub fn shipped() -> anyhow::Result<Vec<App>> {
    SHIPPED.iter().map(|text| App::parse(text)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_description_shipped_is_whole() {
        let apps = shipped().unwrap();
        assert_eq!(apps.len(), 2);
        assert!(apps[0].proven && !apps[1].proven);
        for app in &apps {
            assert!(app.search_url("café").starts_with("https://"));
        }
    }

    #[test]
    fn words_go_into_the_address_with_their_accents() {
        let app = &shipped().unwrap()[0];
        assert_eq!(
            app.search_url("café em  grãos"),
            "https://lista.mercadolivre.com.br/caf%C3%A9-em-gr%C3%A3os"
        );
        let hostile = app.search_url("a'; rm -rf / ?x=1#y $(z)");
        assert!(hostile
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":/.%-_".contains(&b)));
        assert_eq!(bare("Wi-Fi 2.5\" São"), "wifi25sao");
    }
}
