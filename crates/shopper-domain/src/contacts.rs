//! Contacts and documents inside free text. What a seller wrote reaches an
//! agent with them covered; a text that would leave in the name of a person is
//! refused when it has any. Written out in words they pass: that is why the
//! person reads the whole text before saying yes.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::normalize::is_unseen;

/// What stands in the place of a contact.
pub const COVERED: &str = "[contato oculto]";

struct Pattern {
    name: &'static str,
    /// Also covered in what a store wrote. The others are common in the text
    /// of an offer and only matter in one that leaves.
    in_listings: bool,
    regex: Regex,
}

fn patterns() -> &'static [Pattern] {
    static PATTERNS: OnceLock<Vec<Pattern>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            (
                "email",
                true,
                r"(?i)\b[a-z0-9._%+-]+\s?@\s?[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}\b",
            ),
            (
                "document",
                true,
                r"\b\d{3}\.\d{3}\.\d{3}-\d{2}\b|\b\d{2}\.\d{3}\.\d{3}/\d{4}-\d{2}\b",
            ),
            (
                "phone",
                true,
                r"(?:\+?55[\s.-]?)?\(\d{2}\)\s?(?:9[\s.-]?)?\d{4}[\s.-]?\d{4}\b|\b(?:55[\s.-]?)?[1-9]\d[\s.-]?9[\s.-]?\d{4}[\s.-]?\d{4}\b",
            ),
            (
                "phone",
                true,
                r"(?i)\b(?:whats\s?app|whats|zap|telegram|tel|telefone|fone|celular)\b[\s.:]*\d[\d\s.()-]{6,}\d",
            ),
            ("link", false, r"(?i)\bhttps?://\S+|\bwww\.\S+|\bwa\.me/\S+"),
            ("document", false, r"\b\d{11}\b|\b\d{14}\b"),
            (
                "pix_key",
                false,
                r"(?i)\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b|\bchave\s+pix\b",
            ),
            ("postal_code", false, r"\b\d{5}-\d{3}\b|(?i)\bcep\b[\s:]*\d{8}\b"),
            (
                "address",
                false,
                r"(?i)\b(?:rua|avenida|av\.|travessa|alameda|estrada|rodovia|praça)\s+[^\n\d]{2,60}\d{1,5}\b",
            ),
        ]
        .into_iter()
        .map(|(name, in_listings, text)| Pattern {
            name,
            in_listings,
            regex: Regex::new(text).expect("valid embedded pattern"),
        })
        .collect()
    })
}

/// The text of a store or of a seller with contacts and documents covered, and
/// without what a person would not see in it.
pub fn cover_contacts(text: &str) -> String {
    let mut out: String = text.chars().filter(|c| !is_unseen(*c)).collect();
    for pattern in patterns().iter().filter(|pattern| pattern.in_listings) {
        if pattern.regex.is_match(&out) {
            out = pattern.regex.replace_all(&out, COVERED).into_owned();
        }
    }
    out
}

/// The first kind of personal data found in a text that would leave.
pub fn personal_data(text: &str) -> Option<&'static str> {
    patterns()
        .iter()
        .find(|pattern| pattern.regex.is_match(text))
        .map(|pattern| pattern.name)
}

/// Letters nobody sees and marks that turn the order of the writing: with
/// them, what is read is not what is sent.
pub fn has_hidden_characters(text: &str) -> bool {
    text.chars()
        .any(|c| (c.is_control() && c != '\n') || is_unseen(c))
}

/// The fields of an answer that hold words of a store or of a seller.
const FREE_TEXT: [&str; 13] = [
    "text",
    "answer",
    "question",
    "title",
    "description",
    "name",
    "raw",
    "condition_raw",
    "label",
    "category",
    "city",
    "variant_key",
    "official_store",
];
/// The ones whose every value is such a text.
const FREE_TEXT_MAPS: [&str; 2] = ["attributes", "stated"];

/// Covers the contacts of an answer about listings, field by field. Links,
/// codes and numbers of the shop itself stay as they are.
pub fn cover_answer(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(cover_answer),
        Value::Object(fields) => {
            for (key, value) in fields.iter_mut() {
                let key = key.as_str();
                match value {
                    held if FREE_TEXT_MAPS.contains(&key) => cover_all(held),
                    Value::String(text) if FREE_TEXT.contains(&key) => {
                        *text = cover_contacts(text);
                    }
                    other => cover_answer(other),
                }
            }
        }
        _ => {}
    }
}

fn cover_all(value: &mut Value) {
    match value {
        Value::String(text) => *text = cover_contacts(text),
        Value::Array(items) => items.iter_mut().for_each(cover_all),
        Value::Object(fields) => fields.values_mut().for_each(cover_all),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn contacts_are_covered_and_the_numbers_of_a_product_are_not() {
        for (text, covered) in [
            ("Chame no (21) 99999-0000", "Chame no [contato oculto]"),
            ("Fone 21 99999-0000 hoje", "Fone [contato oculto] hoje"),
            ("+55 (11) 3333-0000", "[contato oculto]"),
            ("zap: 9999 0000", "[contato oculto]"),
            ("escreva a vendas@example.org", "escreva a [contato oculto]"),
            ("CPF 111.222.333-44", "CPF [contato oculto]"),
            // Cut by a letter nobody sees, it is still a telephone.
            ("zap 21 99\u{200b}999-00\u{2060}00", "zap [contato oculto]"),
        ] {
            assert_eq!(cover_contacts(text), covered, "{text}");
        }
        for plain in [
            "SSD Kingston NV3 2TB, 6000 MB/s, modelo SNV3S/2000G",
            "EAN 7891129594487",
            "Processador Ryzen 7 9800X3D 4.7 GHz (5.2 GHz)",
            "Código 12345-678, R$ 1.099,90 em 10x de R$ 109,99",
            "Garantia de 12 meses, 110V/220V, 2026",
        ] {
            assert_eq!(cover_contacts(plain), plain);
        }
    }

    #[test]
    fn a_text_that_leaves_has_no_personal_data() {
        for (text, kind) in [
            ("Entregue no CEP 20000-000", "postal_code"),
            ("Moro na Rua das Flores, 123", "address"),
            ("Minha chave pix segue", "pix_key"),
            ("Veja em https://example.org/x", "link"),
            ("meu CPF é 11122233344", "document"),
            ("ligue (21) 99999-0000", "phone"),
        ] {
            assert_eq!(personal_data(text), Some(kind), "{text}");
        }
        assert_eq!(personal_data("O console acompanha a fonte original?"), None);
        assert_eq!(personal_data("Aceita R$ 200,00 à vista?"), None);
    }

    #[test]
    fn letters_nobody_sees_are_found() {
        assert!(has_hidden_characters("comprar\u{202e}oãn"));
        assert!(has_hidden_characters("a\u{200b}b"));
        assert!(!has_hidden_characters(
            "Ótimo preço, é o que faltava.\nObrigado."
        ));
    }

    #[test]
    fn contacts_in_questions_and_answers_are_covered() {
        let mut page = json!({
            "total": 1,
            "third_party_text": true,
            "questions": [{
                "id": 21999990000u64,
                "item_id": "MLB90000001",
                "text": "Ana, escreva a ana@example.org",
                "answer": "Ligue 21 99\u{200b}999-0000"
            }]
        });
        cover_answer(&mut page);
        let question = &page["questions"][0];
        assert_eq!(question["id"], 21999990000u64);
        assert_eq!(question["text"], "Ana, escreva a [contato oculto]");
        assert_eq!(question["answer"], "Ligue [contato oculto]");
        assert_eq!(page["third_party_text"], true);
    }

    #[test]
    fn an_answer_is_covered_only_where_a_seller_writes() {
        let mut answer = json!({
            "listing_id": "lst_21999990000",
            "url": "https://store.example.org/21999990000",
            "title": "Console, zap 21 99999-0000",
            "card": { "seller": { "name": "Ana 21999990000", "public_id": "21999990000" } },
            "variant_key": "Preto, ana@example.org",
            "location": { "city": "Niterói \u{e0061}21 99999-0000" },
            "attributes": { "Contato": "ana@example.org", "Voltagem": "110V" },
            "provenance": [{ "field": "title", "raw": "zap 21 99999-0000" }],
        });
        cover_answer(&mut answer);
        assert_eq!(answer["listing_id"], "lst_21999990000");
        assert_eq!(answer["url"], "https://store.example.org/21999990000");
        assert!(!answer["title"].as_str().unwrap().contains("99999"));
        assert_eq!(answer["card"]["seller"]["name"], "Ana [contato oculto]");
        assert_eq!(answer["variant_key"], "Preto, [contato oculto]");
        assert_eq!(answer["location"]["city"], "Niterói [contato oculto]");
        assert_eq!(answer["attributes"]["Contato"], COVERED);
        assert_eq!(answer["attributes"]["Voltagem"], "110V");
        assert_eq!(answer["provenance"][0]["raw"], "zap [contato oculto]");
    }
}
