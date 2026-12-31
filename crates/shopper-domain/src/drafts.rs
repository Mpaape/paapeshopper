//! Drafts of what a person wants to sell. Nothing here leaves for a store: a
//! draft is words, photos and facts, with a check by fixed rules that says
//! what is missing. A fact only an agent said is not one until the person
//! says it too.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::contacts::{has_hidden_characters, personal_data};
use crate::error::DomainError;
use crate::ids::{DraftId, PersonId, PhotoId, TokenId};
use crate::listing::Condition;
use crate::money::Money;
use crate::normalize::matching_key;
use crate::requests::MAX_QUANTITY;

pub const MAX_TITLE_CHARS: usize = 120;
pub const MAX_TEXT_CHARS: usize = 5000;
pub const MAX_NOTES_CHARS: usize = 1000;
pub const MAX_FACT_CHARS: usize = 120;
pub const MAX_PHOTOS: usize = 12;
pub const MAX_DRAFTS: usize = 100;

/// What a buyer holds the seller to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactKind {
    /// One of the canonical conditions.
    Condition,
    Original,
    Sealed,
    Warranty,
    Invoice,
    Voltage,
    Capacity,
    Defects,
}

impl FactKind {
    pub const ALL: [FactKind; 8] = [
        Self::Condition,
        Self::Original,
        Self::Sealed,
        Self::Warranty,
        Self::Invoice,
        Self::Voltage,
        Self::Capacity,
        Self::Defects,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Condition => "condition",
            Self::Original => "original",
            Self::Sealed => "sealed",
            Self::Warranty => "warranty",
            Self::Invoice => "invoice",
            Self::Voltage => "voltage",
            Self::Capacity => "capacity",
            Self::Defects => "defects",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub value: String,
    /// The person said it, or confirmed what an agent said.
    pub confirmed: bool,
}

/// The words of a draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftBody {
    pub title: String,
    pub text: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Money>,
    pub quantity: u32,
    /// The few words the person began with.
    pub notes: String,
    pub facts: BTreeMap<FactKind, Fact>,
}

impl Default for DraftBody {
    fn default() -> Self {
        Self {
            title: String::new(),
            text: String::new(),
            category: String::new(),
            price: None,
            quantity: 1,
            notes: String::new(),
            facts: BTreeMap::new(),
        }
    }
}

/// Where a photo is from, as only the person can say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhotoOrigin {
    /// The person took it.
    Mine,
    /// Its author lets them use it.
    Allowed,
}

impl PhotoOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mine => "mine",
            Self::Allowed => "allowed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPhoto {
    pub id: PhotoId,
    pub width: u32,
    pub height: u32,
    pub by_agent: bool,
    /// `None` until the person looked at it.
    pub origin: Option<PhotoOrigin>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaleDraft {
    pub id: DraftId,
    pub person_id: PersonId,
    pub body: DraftBody,
    pub photos: Vec<DraftPhoto>,
    /// The agent that began it; `None` when the person did.
    pub agent_id: Option<TokenId>,
    pub agent_name: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// What changes in a draft. An empty text takes a field or a fact away.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub price: Option<Money>,
    #[serde(default)]
    pub quantity: Option<u32>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub facts: BTreeMap<FactKind, String>,
}

/// Something that keeps a draft from being ready.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub code: &'static str,
    /// The fact, or the kind of data, it is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<&'static str>,
}

fn plain(name: &str, text: &str, most: usize) -> Result<String, DomainError> {
    // A form sends its lines with a carriage return.
    let text = text.replace("\r\n", "\n");
    let text = text.trim();
    if text.chars().count() > most || has_hidden_characters(text) {
        return Err(DomainError::invalid(format!(
            "{name} is plain text of at most {most} characters"
        )));
    }
    Ok(text.to_owned())
}

impl DraftBody {
    pub fn condition(&self) -> Option<Condition> {
        let fact = self.facts.get(&FactKind::Condition)?;
        Condition::parse_canonical(&fact.value)
    }

    /// Changes what the patch names. A fact keeps who said it while its value
    /// is the same; another value is of whoever says it now.
    pub fn apply(&mut self, patch: DraftPatch, by_person: bool) -> Result<(), DomainError> {
        let mut next = self.clone();
        for (field, value, name, most) in [
            (&mut next.title, &patch.title, "title", MAX_TITLE_CHARS),
            (&mut next.text, &patch.text, "text", MAX_TEXT_CHARS),
            (
                &mut next.category,
                &patch.category,
                "category",
                MAX_TITLE_CHARS,
            ),
            (&mut next.notes, &patch.notes, "notes", MAX_NOTES_CHARS),
        ] {
            if let Some(value) = value {
                *field = plain(name, value, most)?;
            }
        }
        if let Some(price) = patch.price {
            if price.minor_units() <= 0 {
                return Err(DomainError::invalid("price is above zero"));
            }
            next.price = Some(price);
        }
        if let Some(quantity) = patch.quantity {
            if !(1..=MAX_QUANTITY).contains(&quantity) {
                return Err(DomainError::invalid(format!(
                    "quantity is 1 to {MAX_QUANTITY}"
                )));
            }
            next.quantity = quantity;
        }
        for (kind, value) in patch.facts {
            let value = plain(kind.as_str(), &value, MAX_FACT_CHARS)?;
            if value.is_empty() {
                next.facts.remove(&kind);
                continue;
            }
            if kind == FactKind::Condition
                && !matches!(
                    Condition::parse_canonical(&value),
                    Some(condition) if condition != Condition::Unknown
                )
            {
                return Err(DomainError::invalid(
                    "condition is new, used, refurbished or for_parts",
                ));
            }
            if next.facts.get(&kind).is_none_or(|fact| fact.value != value) {
                let confirmed = by_person;
                next.facts.insert(kind, Fact { value, confirmed });
            }
        }
        *self = next;
        Ok(())
    }

    /// The person says that a fact is so. The value they saw goes with it.
    pub fn confirm(&mut self, kind: FactKind, value: &str) -> bool {
        match self.facts.get_mut(&kind) {
            Some(fact) if fact.value == value => {
                fact.confirmed = true;
                true
            }
            _ => false,
        }
    }

    /// The facts the title and the text claim, by the words they use.
    fn claims(&self) -> Vec<FactKind> {
        let said = matching_key(&format!("{} {}", self.title, self.text));
        let words: Vec<&str> = said
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        let has = |any: &[&str]| words.iter().any(|word| any.contains(word));
        let mut claims = Vec::new();
        if has(&["original", "originais"]) {
            claims.push(FactKind::Original);
        }
        if has(&["lacrado", "lacrada", "lacrados", "lacradas"]) {
            claims.push(FactKind::Sealed);
        }
        if has(&["garantia"]) {
            claims.push(FactKind::Warranty);
        }
        if words.windows(2).any(|pair| pair == ["nota", "fiscal"]) {
            claims.push(FactKind::Invoice);
        }
        claims
    }
}

impl SaleDraft {
    /// What is missing, by fixed rules. Empty: the person can take it to a
    /// store.
    pub fn problems(&self) -> Vec<Problem> {
        let body = &self.body;
        let mut found = Vec::new();
        let mut add = |code, about| found.push(Problem { code, about });
        for (code, missing) in [
            ("no_title", body.title.is_empty()),
            ("no_text", body.text.is_empty()),
            ("no_price", body.price.is_none()),
            ("no_condition", body.condition().is_none()),
            ("no_photo", self.photos.is_empty()),
            (
                "photo_not_seen",
                self.photos.iter().any(|photo| photo.origin.is_none()),
            ),
        ] {
            if missing {
                add(code, None);
            }
        }
        for (kind, fact) in &body.facts {
            if !fact.confirmed {
                add("unconfirmed_fact", Some(kind.as_str()));
            }
        }
        for kind in body.claims() {
            if !body.facts.contains_key(&kind) {
                add("claim_without_fact", Some(kind.as_str()));
            }
        }
        for text in [&body.title, &body.text] {
            if let Some(kind) = personal_data(text) {
                add("personal_data", Some(kind));
                break;
            }
        }
        found
    }

    pub fn is_ready(&self) -> bool {
        self.problems().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::Currency;
    use time::macros::datetime;

    fn draft() -> SaleDraft {
        let now = datetime!(2026-12-27 15:00 UTC);
        SaleDraft {
            id: DraftId::parse("drf_1").unwrap(),
            person_id: PersonId::parse("ana").unwrap(),
            body: DraftBody::default(),
            photos: vec![DraftPhoto {
                id: PhotoId::parse("pho_1").unwrap(),
                width: 800,
                height: 600,
                by_agent: false,
                origin: Some(PhotoOrigin::Mine),
            }],
            agent_id: None,
            agent_name: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn patch(title: &str, text: &str, facts: &[(FactKind, &str)]) -> DraftPatch {
        DraftPatch {
            title: Some(title.into()),
            text: Some(text.into()),
            price: Some(Money::new(Currency::parse("BRL").unwrap(), 25_000).unwrap()),
            facts: facts
                .iter()
                .map(|(kind, value)| (*kind, (*value).to_owned()))
                .collect(),
            ..Default::default()
        }
    }

    fn codes(draft: &SaleDraft) -> Vec<(&'static str, Option<&'static str>)> {
        draft
            .problems()
            .into_iter()
            .map(|problem| (problem.code, problem.about))
            .collect()
    }

    #[test]
    fn a_fact_only_an_agent_said_keeps_the_draft_from_being_ready() {
        let mut d = draft();
        let used = [(FactKind::Condition, "used")];
        d.body
            .apply(patch("Console", "Funciona bem.", &used), false)
            .unwrap();
        assert_eq!(codes(&d), [("unconfirmed_fact", Some("condition"))]);

        // Saving the page with the same value confirms nothing.
        d.body
            .apply(patch("Console", "Funciona bem.", &used), true)
            .unwrap();
        assert!(!d.is_ready());
        // Nor does a yes to a value that is not there any more.
        assert!(!d.body.confirm(FactKind::Condition, "new"));
        assert!(d.body.confirm(FactKind::Condition, "used"));
        assert!(d.is_ready());

        // The agent says it again: still confirmed. It says another: not.
        d.body
            .apply(patch("Console", "Funciona bem.", &used), false)
            .unwrap();
        assert!(d.is_ready());
        let new = [(FactKind::Condition, "new")];
        d.body
            .apply(patch("Console", "Funciona bem.", &new), false)
            .unwrap();
        assert_eq!(codes(&d), [("unconfirmed_fact", Some("condition"))]);
    }

    #[test]
    fn a_claim_in_the_text_asks_for_its_fact() {
        let mut d = draft();
        let used = (FactKind::Condition, "used");
        d.body
            .apply(
                patch("Console original", "Com garantia e nota fiscal.", &[used]),
                true,
            )
            .unwrap();
        assert_eq!(
            codes(&d),
            [
                ("claim_without_fact", Some("original")),
                ("claim_without_fact", Some("warranty")),
                ("claim_without_fact", Some("invoice")),
            ]
        );
        let facts = [
            used,
            (FactKind::Original, "sim"),
            (FactKind::Warranty, "não"),
            (FactKind::Invoice, "sim"),
        ];
        d.body
            .apply(patch("Console original", "Sem garantia.", &facts), true)
            .unwrap();
        assert!(d.is_ready());
    }

    #[test]
    fn what_is_missing_is_named_and_what_does_not_fit_changes_nothing() {
        let mut d = draft();
        d.photos[0].origin = None;
        assert_eq!(
            codes(&d),
            [
                ("no_title", None),
                ("no_text", None),
                ("no_price", None),
                ("no_condition", None),
                ("photo_not_seen", None),
            ]
        );
        let before = d.body.clone();
        for facts in [&[(FactKind::Condition, "quase novo")][..], &[]] {
            let title = if facts.is_empty() {
                "x".repeat(MAX_TITLE_CHARS + 1)
            } else {
                "Console".to_owned()
            };
            assert!(d.body.apply(patch(&title, "", facts), true).is_err());
            assert_eq!(d.body, before);
        }
        d.body
            .apply(patch("Console", "Fale no (21) 99999-0000", &[]), true)
            .unwrap();
        assert!(codes(&d).contains(&("personal_data", Some("phone"))));
        // A form sends two marks at the end of a line.
        d.body
            .apply(patch("Console", "Um\r\ndois", &[]), true)
            .unwrap();
        assert_eq!(d.body.text, "Um\ndois");
    }
}
