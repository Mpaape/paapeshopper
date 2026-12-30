//! Amounts as an application writes them or tells them to a screen reader.

use std::sync::LazyLock;

use regex::Regex;
use shopper_domain::{parse_localized, Currency, Money};

static SPOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\d[\d.]*) rea(?:l|is)\b(?: e (\d{1,2}) centavos?\b)?").expect("valid pattern")
});
static PRINTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(R\$|US ?\$|\$)\s?(\d[\d.,]*\d|\d)").expect("valid pattern"));

fn in_currency(code: &str, locale: &str, digits: &str) -> Option<Money> {
    parse_localized(digits, locale, &Currency::parse(code).ok()?).ok()
}

/// The first amount in a text: `70 Reais e 36 Centavos`, `R$ 1.239,90` or
/// `US $4.39`. A text without a currency has no amount: a number alone could
/// be anything. An amount said in a way not known here is none at all, rather
/// than a part of it.
pub fn amount(text: &str) -> Option<Money> {
    if let Some(found) = SPOKEN.captures(text) {
        let (before, after) = (&text[..found.get(0)?.start()], &text[found.get(0)?.end()..]);
        let cents_lost = found.get(2).is_none() && after.to_lowercase().contains("centavo");
        // "2 mil 500 Reais" is not 500.
        let part = before.split_whitespace().next_back() == Some("mil");
        if cents_lost || part {
            return None;
        }
        let cents = match found.get(2) {
            Some(cents) => format!("{:0>2}", cents.as_str()),
            None => "00".to_owned(),
        };
        return in_currency("BRL", "pt-BR", &format!("{},{cents}", &found[1]));
    }
    let found = PRINTED.captures(text)?;
    match &found[1] {
        "R$" => in_currency("BRL", "pt-BR", &found[2]),
        _ => in_currency("USD", "en-US", &found[2]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_keep_their_cents_and_their_currency() {
        for (text, code, units) in [
            ("70 Reais e 36 Centavos", "BRL", 7_036),
            ("1.239 Reais", "BRL", 123_900),
            ("1247 Reais", "BRL", 124_700),
            ("1 Real e 5 Centavos", "BRL", 105),
            ("74 Reais e 04 Centavos", "BRL", 7_404),
            ("Antes: 149 Reais e 00 Centavos", "BRL", 14_900),
            ("ou R$ 75,66 em outros meios", "BRL", 7_566),
            ("R$ 1.239", "BRL", 123_900),
            ("US $4.39", "USD", 439),
            ("$1,204.39", "USD", 120_439),
            ("$7", "USD", 700),
        ] {
            let money = amount(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(
                (money.currency().code(), money.minor_units()),
                (code, units),
                "{text}"
            );
        }
        for text in [
            "",
            "20% OFF",
            "10x",
            "4.9",
            "1.239",
            "€ 12,00",
            "R$ 12.34",
            "2.5 Reais",
            "70 Reais com 36 Centavos",
            "2 mil 500 Reais",
            "3 milhões de Reais",
        ] {
            assert_eq!(amount(text), None, "{text}");
        }
    }
}
