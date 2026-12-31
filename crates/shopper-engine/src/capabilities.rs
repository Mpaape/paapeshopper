//! What each store allows, action by action, from the files of
//! `catalog/actions`. What nobody checked is said to be unverified.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use shopper_domain::auth::Principal;
use shopper_domain::SourceId;
use time::macros::format_description;
use time::Date;

use crate::error::EngineError;
use crate::sources::catalog_entry;
use crate::{source_not_found, Engine};

/// How long a reading of the terms of a store is good for.
const TERMS_HOLD_DAYS: i64 = 180;

/// Something a person does in a store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    Search,
    Seller,
    Delivery,
    Questions,
    Purchases,
    Sales,
    Ask,
    Answer,
    Message,
    Advertise,
    Buy,
}

impl Act {
    pub const ALL: [Act; 11] = [
        Act::Search,
        Act::Seller,
        Act::Delivery,
        Act::Questions,
        Act::Purchases,
        Act::Sales,
        Act::Ask,
        Act::Answer,
        Act::Message,
        Act::Advertise,
        Act::Buy,
    ];
}

/// The way there is to do it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    /// The store shows it to anybody, without an account.
    PublicPage,
    OfficialApi,
    /// Read by a device of the person, only when they search on the page.
    Device,
    /// The person does it, in the store.
    ByHand,
    /// The terms of the store rule out a program.
    Forbidden,
    /// Nobody checked.
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionCard {
    pub way: Way,
    /// What it asks for, for people.
    #[serde(default)]
    pub needs: String,
    /// What the terms say of it, with the clause.
    #[serde(default)]
    pub terms: String,
    /// Where those terms are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

impl ActionCard {
    fn of(way: Way, needs: &str) -> Self {
        Self {
            way,
            needs: needs.to_owned(),
            terms: String::new(),
            address: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoreFile {
    schema_version: u32,
    id: SourceId,
    #[serde(deserialize_with = "day")]
    checked_on: Date,
    actions: BTreeMap<Act, ActionCard>,
}

fn day<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Date, D::Error> {
    let text = String::deserialize(from)?;
    Date::parse(&text, format_description!("[year]-[month]-[day]"))
        .map_err(serde::de::Error::custom)
}

impl StoreFile {
    /// Terms change: what was read long ago is not known any more. Paying by
    /// hand never asked anything of a program.
    fn actions_on(&self, today: Date) -> BTreeMap<Act, ActionCard> {
        let mut actions = self.actions.clone();
        if (today - self.checked_on).whole_days() > TERMS_HOLD_DAYS {
            for (act, card) in &mut actions {
                if *act != Act::Buy {
                    *card = ActionCard::of(Way::Unverified, "");
                }
            }
        }
        actions
    }
}

/// What a store allows, for who asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoreCapabilities {
    pub source: SourceId,
    pub name: String,
    /// The day the terms were read; `None` when nobody read them.
    pub checked_on: Option<String>,
    /// Whether a search made by a tool reaches the store now.
    pub answers_tools: bool,
    pub actions: BTreeMap<Act, ActionCard>,
}

fn files() -> &'static [StoreFile] {
    static FILES: OnceLock<Vec<StoreFile>> = OnceLock::new();
    FILES.get_or_init(|| {
        [
            include_str!("../../../catalog/actions/aliexpress.json"),
            include_str!("../../../catalog/actions/mercado-livre.json"),
            include_str!("../../../catalog/actions/olx.json"),
        ]
        .into_iter()
        .map(|text| serde_json::from_str(text).expect("valid embedded store file"))
        .collect()
    })
}

/// The way there is in a store for one action, by its file.
pub fn way_of(source: &SourceId, act: Act) -> Way {
    match files().iter().find(|file| file.id == *source) {
        Some(file) => file.actions.get(&act).map_or(Way::Unverified, |c| c.way),
        // Paying by hand asks nothing of a program.
        None if act == Act::Buy => Way::ByHand,
        None => Way::Unverified,
    }
}

impl Engine {
    pub async fn store_capabilities(
        &self,
        principal: &Principal,
        source: &SourceId,
    ) -> Result<StoreCapabilities, EngineError> {
        let loaded = self.registry.descriptor(source);
        let known = catalog_entry(source.as_str());
        let name = match (loaded, known) {
            (Some(descriptor), _) => descriptor.name,
            (None, Some(entry)) => entry.name.clone(),
            (None, None) => return Err(source_not_found(source)),
        };
        let answers_tools = self.stores_for_tools(principal).await?.contains(source);
        if let Some(file) = files().iter().find(|file| file.id == *source) {
            return Ok(StoreCapabilities {
                source: source.clone(),
                name,
                checked_on: Some(file.checked_on.to_string()),
                answers_tools,
                actions: file.actions_on(self.now().date()),
            });
        }
        let actions = Act::ALL
            .into_iter()
            .map(|act| {
                let card = match act {
                    Act::Buy => ActionCard::of(
                        way_of(source, act),
                        "A pessoa paga no aplicativo ou no site da loja.",
                    ),
                    Act::Search if answers_tools => ActionCard::of(Way::PublicPage, ""),
                    Act::Search if known.is_some_and(|entry| entry.status == "blocked") => {
                        ActionCard::of(
                            Way::Forbidden,
                            known.map_or("", |entry| entry.reason.as_str()),
                        )
                    }
                    _ => ActionCard::of(Way::Unverified, ""),
                };
                (act, card)
            })
            .collect();
        Ok(StoreCapabilities {
            source: source.clone(),
            name,
            checked_on: None,
            answers_tools,
            actions,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_store_file_says_every_action_and_names_its_terms() {
        assert_eq!(files().len(), 3);
        for file in files() {
            assert_eq!(file.schema_version, 1, "{}", file.id);
            assert!(catalog_entry(file.id.as_str()).is_some(), "{}", file.id);
            for act in Act::ALL {
                let card = file
                    .actions
                    .get(&act)
                    .unwrap_or_else(|| panic!("{} does not say {act:?}", file.id));
                // What is ruled out says by which words, and what is not
                // checked promises nothing.
                match card.way {
                    Way::Forbidden => assert!(!card.terms.is_empty(), "{} {act:?}", file.id),
                    Way::Unverified => assert!(card.needs.is_empty(), "{} {act:?}", file.id),
                    _ => assert!(!card.needs.is_empty(), "{} {act:?}", file.id),
                }
                if let Some(address) = &card.address {
                    assert!(address.starts_with("https://") && !card.terms.is_empty());
                }
            }
        }
    }

    #[test]
    fn terms_read_more_than_180_days_ago_say_nothing_any_more() {
        for file in files() {
            let last = file.checked_on + time::Duration::days(TERMS_HOLD_DAYS);
            assert_eq!(file.actions_on(last), file.actions, "{}", file.id);
            for (act, card) in file.actions_on(last.next_day().unwrap()) {
                let way = if act == Act::Buy {
                    Way::ByHand
                } else {
                    Way::Unverified
                };
                assert_eq!(card.way, way, "{} {act:?}", file.id);
            }
        }
    }

    #[test]
    fn a_field_nobody_knows_is_refused_and_no_store_is_paid_by_a_program() {
        let text = r#"{"way":"by_hand","needs":"x","pays":true}"#;
        assert!(serde_json::from_str::<ActionCard>(text).is_err());
        for file in files() {
            assert_eq!(way_of(&file.id, Act::Buy), Way::ByHand);
        }
        let unknown = SourceId::parse("loja-desconhecida").unwrap();
        assert_eq!(way_of(&unknown, Act::Advertise), Way::Unverified);
    }
}
