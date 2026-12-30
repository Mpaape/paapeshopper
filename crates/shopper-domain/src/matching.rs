//! How well a listing answers the words a person typed. Stores answer a word
//! they do not have with whatever is near it: dog food for a disk, coloured
//! glue for running shoes. Fixed rules only, the same for every store:
//!
//! - words are compared whole, without accents, case or plural, so `racao` is
//!   not found inside `decoracao`;
//! - a number and its unit are one word (`1 TB`, `1TB` and `1000 GB` are the
//!   same), and so are the few names of one product listed in `SAME`;
//! - the title, the category, the address and the product code are read; what
//!   none of them says is a word that is missing, never one that is guessed.

use std::collections::BTreeSet;

use crate::normalize::matching_key;
use crate::search::ListingCard;

/// How many of the words a listing has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WordMatch {
    None,
    Some,
    All,
}

/// Different names of one product, in the words a search has. The words of
/// one name must all be there.
const SAME: &[&[&str]] = &[
    &["geladeira", "refrigerador"],
    &["celular", "smartphone"],
    &["tv", "televisao", "televisor"],
    &["notebook", "laptop"],
    &["maquina lavar", "lavadora"],
    &[
        "air fryer",
        "airfryer",
        "fritadeira eletrica",
        "fritadeira ar",
    ],
    &["micro ondas", "microondas"],
    &["ar condicionado", "split"],
    &["guarda roupa", "roupeiro"],
    &["hd", "disco rigido"],
    &["bicicleta", "bike"],
    &["snes", "super nintendo"],
    &["ps5", "playstation 5"],
    &["ps4", "playstation 4"],
];

/// Words that join others, in a search and in a title.
const JOINING: &[&str] = &[
    "a", "as", "o", "os", "e", "de", "da", "do", "das", "dos", "em", "no", "na", "para", "pra",
    "por", "com", "um", "uma", "the", "and", "for", "with",
];

/// Words of a search that say what a person does, not what is looked for.
const ASKING: &[&str] = &[
    "livro", "livros", "comprar", "preco", "barato", "barata", "promocao", "oferta", "loja",
];

/// Before the name of a product, these say that it is made for it.
const FITTING: &[&str] = &[
    "para",
    "p",
    "pra",
    "de",
    "do",
    "da",
    "compativel",
    "com",
    "c",
    "for",
];

/// Names of parts and of things made for another product, when they stand
/// before its name (`lâmpada geladeira`, `capa iphone`).
const PARTS: &[&str] = &[
    "adaptador",
    "adesivo",
    "armario",
    "bebedouro",
    "bolinha",
    "bolsa",
    "borracha",
    "brinquedo",
    "cabo",
    "capa",
    "capinha",
    "carregador",
    "carrinho",
    "case",
    "comedouro",
    "compressor",
    "controle",
    "desempenadeira",
    "dispensador",
    "dispenser",
    "dissipador",
    "emblema",
    "filtro",
    "gaveta",
    "helice",
    "lampada",
    "limpa",
    "luminaria",
    "manual",
    "motoventilador",
    "organizador",
    "peca",
    "pelicula",
    "porta",
    "pote",
    "prateleira",
    "puxador",
    "refil",
    "suporte",
    "tampa",
    "tapete",
    "termostato",
    "trava",
    "ventilador",
];

const UNITS: &[(&str, &str)] = &[
    ("tb", "tb"),
    ("gb", "gb"),
    ("mb", "mb"),
    ("kg", "kg"),
    ("quilos", "kg"),
    ("g", "g"),
    ("mg", "mg"),
    ("ml", "ml"),
    ("l", "l"),
    ("lt", "l"),
    ("litro", "l"),
    ("litros", "l"),
    ("w", "w"),
    ("watts", "w"),
    ("v", "v"),
    ("volts", "v"),
    ("hz", "hz"),
    ("mah", "mah"),
    ("btu", "btu"),
    ("btus", "btu"),
    ("pol", "pol"),
    ("polegada", "pol"),
    ("polegadas", "pol"),
    ("cm", "cm"),
    ("mm", "mm"),
];

fn is_number(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_digit())
        && word.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// A number with its unit, one way to write each amount.
fn amount(number: &str, unit: &str) -> String {
    match (number.parse::<u32>(), unit) {
        (Ok(n), "gb") if n >= 1000 && n % 1000 == 0 => format!("{}tb", n / 1000),
        (Ok(n), "gb") if n >= 1024 && n % 1024 == 0 => format!("{}tb", n / 1024),
        _ => format!("{number}{unit}"),
    }
}

fn unit(word: &str) -> Option<&'static str> {
    UNITS
        .iter()
        .find(|(written, _)| *written == word)
        .map(|(_, unit)| *unit)
}

/// The singular, for the plurals a title has.
fn singular(word: &str) -> String {
    if word.len() < 4 || word.chars().any(|c| c.is_ascii_digit()) {
        return word.to_owned();
    }
    for (plural, one) in [("oes", "ao"), ("ais", "al"), ("eis", "el"), ("ns", "m")] {
        if let Some(root) = word.strip_suffix(plural) {
            return format!("{root}{one}");
        }
    }
    for ending in ["res", "zes"] {
        if word.ends_with(ending) && word.len() > 5 {
            return word[..word.len() - 2].to_owned();
        }
    }
    word.strip_suffix('s').unwrap_or(word).to_owned()
}

/// The words of a text, whole and in one way of writing.
fn words(text: &str) -> Vec<String> {
    let key: Vec<char> = matching_key(text).chars().collect();
    let mut raw: Vec<String> = Vec::new();
    let mut word = String::new();
    for (at, ch) in key.iter().enumerate() {
        let digit_at = |at: usize| key.get(at).is_some_and(char::is_ascii_digit);
        if ch.is_alphanumeric() {
            word.push(*ch);
        } else if matches!(ch, '.' | ',') && at > 0 && digit_at(at - 1) && digit_at(at + 1) {
            // `12.000` is a thousand and `6,1` is a decimal.
            let digits = (at + 1..).take_while(|next| digit_at(*next)).count();
            if digits != 3 {
                word.push('.');
            }
        } else {
            if !word.is_empty() {
                raw.push(std::mem::take(&mut word));
            }
            if *ch == '"' && raw.last().is_some_and(|last| is_number(last)) {
                raw.push("pol".to_owned());
            }
        }
    }
    if !word.is_empty() {
        raw.push(word);
    }
    let mut out: Vec<String> = Vec::with_capacity(raw.len());
    for word in raw {
        let after_number = out.last().is_some_and(|last| is_number(last));
        if let Some(unit) = unit(&word).filter(|_| after_number) {
            let number = out.pop().unwrap_or_default();
            out.push(amount(&number, unit));
            continue;
        }
        let digits = word.len()
            - word
                .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.')
                .len();
        match unit(&word[digits..]) {
            Some(unit) if digits > 0 => out.push(amount(&word[..digits], unit)),
            _ => out.push(singular(&word)),
        }
    }
    out
}

/// The words of a search, ready to be looked for in many listings.
#[derive(Debug, Clone)]
pub struct Wanted {
    /// Each thing asked for, with the ways to write it.
    asked: Vec<Vec<Vec<String>>>,
    /// Which of them the search begins with: in Portuguese, the product
    /// itself (`tênis` of `tênis corrida`).
    first: usize,
    /// The search is a code (EAN, ISBN): the store found by it what no title
    /// has to say.
    code: bool,
}

impl Wanted {
    pub fn new(query: &str) -> Self {
        let mut left: Vec<String> = words(query)
            .into_iter()
            .filter(|word| !JOINING.contains(&word.as_str()))
            .collect();
        let named: Vec<String> = left
            .iter()
            .filter(|word| !ASKING.contains(&word.as_str()))
            .cloned()
            .collect();
        if !named.is_empty() {
            left = named;
        }
        let code =
            left.len() == 1 && left[0].len() >= 8 && left[0].chars().all(|c| c.is_ascii_digit());
        let begins_with = left.first().cloned();
        let mut asked = Vec::new();
        for names in SAME {
            let names: Vec<Vec<String>> = names.iter().map(|name| words(name)).collect();
            let said = names
                .iter()
                .filter(|name| name.iter().all(|word| left.contains(word)))
                .max_by_key(|name| name.len())
                .cloned();
            if let Some(said) = said {
                left.retain(|word| !said.contains(word));
                asked.push(names);
            }
        }
        let mut seen = BTreeSet::new();
        for word in left {
            if seen.insert(word.clone()) {
                asked.push(vec![vec![word]]);
            }
        }
        let first = asked
            .iter()
            .position(|names| {
                names
                    .iter()
                    .flatten()
                    .any(|word| Some(word) == begins_with.as_ref())
            })
            .unwrap_or(0);
        Self { asked, first, code }
    }

    /// How many of the words the listing has.
    pub fn judge(&self, card: &ListingCard) -> WordMatch {
        self.judge_first(card).0
    }

    /// The same, and whether it has the one the search begins with.
    pub fn judge_first(&self, card: &ListingCard) -> (WordMatch, bool) {
        if self.asked.is_empty() || self.code {
            return (WordMatch::All, true);
        }
        let mut had: BTreeSet<String> = words(&card.title).into_iter().collect();
        if let Some(category) = &card.category {
            had.extend(words(category));
        }
        had.extend(words(&address_words(card)));
        // Model numbers are written with and without spaces and hyphens.
        let squeezed: String = matching_key(&card.title)
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        let has = |word: &String| {
            had.contains(word)
                || word.len() >= 5
                    && word.chars().any(|c| c.is_ascii_digit())
                    && word.chars().any(|c| c.is_alphabetic())
                    && squeezed.contains(word.as_str())
        };
        let found: Vec<bool> = self
            .asked
            .iter()
            .map(|names| names.iter().any(|name| name.iter().all(has)))
            .collect();
        let words = match found.iter().filter(|found| **found).count() {
            0 => WordMatch::None,
            n if n == self.asked.len() => WordMatch::All,
            _ => WordMatch::Some,
        };
        (words, found[self.first])
    }

    /// Whether the title names the product by the words, near its beginning,
    /// instead of a part of it, something made for it or something that has it
    /// inside.
    pub fn names(&self, title: &str) -> bool {
        if self.asked.is_empty() {
            return true;
        }
        let title = words(title);
        let first = title.iter().position(|word| {
            self.asked
                .iter()
                .flatten()
                .flatten()
                .any(|wanted| wanted == word)
        });
        match first {
            Some(0) => true,
            Some(at) => {
                at <= 3
                    && !FITTING.contains(&title[at - 1].as_str())
                    && !title[..at]
                        .iter()
                        .any(|word| PARTS.contains(&word.as_str()))
            }
            None => false,
        }
    }
}

/// The path of the listing, which in many stores has the whole name when the
/// title is short.
fn address_words(card: &ListingCard) -> String {
    url::Url::parse(card.url.as_str())
        .map(|url| url.path().replace('/', " "))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ordering::tests::card as plain;
    use crate::PriceKind;

    fn judge(query: &str, title: &str) -> WordMatch {
        Wanted::new(query).judge(&plain("a", title, None, PriceKind::Unknown))
    }

    #[test]
    fn words_are_whole_and_amounts_are_written_one_way() {
        use WordMatch::{All, None, Some};
        for (query, title, expected) in [
            ("ssd 1tb", "SSD Kingston NV3, 1 TB, M.2 2280", All),
            ("ssd 1tb", "SSD NVMe Hiksemi 1024GB", All),
            ("ssd 1tb", "SSD Husky 240GB SATA III", Some),
            ("ssd 1tb", "Trissulfin Sid 1600mg Ourofino", None),
            ("racao", "Rack 2 portas decoração", None),
            ("racao", "WaterCooler para refrigeração", None),
            ("racao", "Rações para cães", All),
            ("tenis corrida", "Tênis de Corrida Mizuno", All),
            ("tenis corrida", "Massa corrida 18 litros", Some),
            ("tenis corrida", "Cola colorida 6 cores", None),
            ("geladeira", "Refrigerador Consul 377 Litros", All),
            ("geladeira 377l", "Refrigerador Consul 377 Litros", All),
            ("maquina de lavar 12kg", "Lavadora Brastemp 12 kg", All),
            (
                "ar condicionado 12000 btus",
                "Split Hi Wall 12.000 BTU/h",
                All,
            ),
            ("monitor 27 polegadas", "Monitor Gamer 27\" Full HD", All),
            ("brm46mk", "Geladeira Brastemp BRM-46 MK Inox", All),
            ("livro dom casmurro", "Dom Casmurro", All),
            ("7891234567895", "Café em grãos", All),
            ("de", "Café em grãos", All),
        ] {
            assert_eq!(judge(query, title), expected, "{query} in {title}");
        }
    }

    #[test]
    fn the_word_a_search_begins_with_is_the_product() {
        let first = |query: &str, title: &str| {
            let card = plain("a", title, None, PriceKind::Unknown);
            Wanted::new(query).judge_first(&card)
        };
        assert_eq!(
            first("tenis corrida", "Tênis Olympikus Rush"),
            (WordMatch::Some, true)
        );
        assert_eq!(
            first("tenis corrida", "Massa corrida 18 L"),
            (WordMatch::Some, false)
        );
        assert!(first("consul geladeira", "Fogão Consul").1);
    }

    #[test]
    fn the_product_is_told_from_what_is_made_for_it() {
        for (query, title, names) in [
            ("geladeira", "Geladeira Consul Frost Free", true),
            ("geladeira", "Kit Geladeira Frost Free 570L", true),
            ("geladeira", "Emblema para Geladeira Brastemp", false),
            ("geladeira", "Armário de Geladeira p/ Cozinha", false),
            ("geladeira", "Lâmpada Tubular Geladeira Sadokin", false),
            (
                "lampada geladeira",
                "Lâmpada Tubular Geladeira Sadokin",
                true,
            ),
            ("geladeira", "Mini Geladeira 4L", true),
            (
                "ssd 1tb",
                "Computador Completo Intel Core i7 16GB SSD 1TB",
                false,
            ),
            ("ssd 1tb", "SSD Kingston 1TB", true),
            ("iphone 15", "Smartphone Apple iPhone 15 128GB", true),
            ("iphone 15", "Capa compatível com iPhone 15", false),
            ("dom casmurro", "Livro - Dom Casmurro", true),
        ] {
            assert_eq!(Wanted::new(query).names(title), names, "{query} in {title}");
        }
    }
}
